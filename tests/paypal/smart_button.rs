//! The Smart Button: checkout places the order and sends the shopper to the plugin's page (or a
//! shop embeds the button in checkout). The button opens one PayPal order per payment under an
//! idempotency key, and the capture pays the order only when PayPal's order and capture are for
//! this payment, its amount, its currency and this shop's merchant.

use laravel::Application;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rusty_register::models::sales::Order;
use rusty_register_paypal::models::PaypalPayment;
use serde_json::{Value, json};

use crate::mock::{self, CLIENT_ID};
use crate::support::{
    SMART_BUTTON, Shopper, assert_settled_once, assert_unpaid, attribute_after, enabled, notifications_of, order_with,
    path_of, product, reload, sell_in, standard_only,
};

/// An order placed with the Smart Button in EUR.
async fn placed(app: &Application) -> laravel::Result<(Shopper<'_>, String, Order, PaypalPayment)> {
    sell_in("EUR").await?;
    let product = product(app, "123.45").await?;
    order_with(app, &product, SMART_BUTTON).await
}

async fn create_order(shopper: &Shopper<'_>, payment: &PaypalPayment) -> TestResponse {
    shopper
        .post_json(
            &format!("/paypal/smart-button/pay/{}/orders", payment.reference),
            json!({}),
        )
        .await
}

async fn capture(shopper: &Shopper<'_>, payment: &PaypalPayment, paypal_order: &str) -> TestResponse {
    shopper
        .post_json(
            &format!("/paypal/smart-button/pay/{}/capture", payment.reference),
            json!({ "order_id": paypal_order }),
        )
        .await
}

fn id_of(response: &TestResponse) -> String {
    response.json()["id"].as_str().unwrap_or_default().to_owned()
}

#[laravel::test(app = enabled)]
async fn the_page_shows_the_button_for_the_payment(app: Application) -> laravel::Result<()> {
    let (_paypal, http) = mock::paypal();
    let (shopper, page, order, payment) = placed(&app).await?;

    assert!(path_of(&page).starts_with("/paypal/smart-button/pay/PP"), "{page}");
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert_eq!(payment.currency, "EUR");

    let response = shopper.get(&path_of(&page)).await;
    response
        .assert_ok()
        .assert_see("data-paypal-smart-button")
        .assert_see("smart-button.js")
        .assert_see(&format!("client-id={CLIENT_ID}"))
        .assert_see("currency=EUR");
    let html = response.text();
    assert!(
        attribute_after(&html, "data-pay-url=\"").is_some_and(|url| url.ends_with(&payment.reference)),
        "{html}"
    );
    assert!(!html.contains(mock::CLIENT_SECRET), "the secret never reaches the page");

    // The page alone pays nothing.
    assert_unpaid(&order, &payment).await?;
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_approved_order_is_captured_and_pays_the_order_once(app: Application) -> laravel::Result<()> {
    let (paypal, http) = mock::paypal();
    let (shopper, page, order, payment) = placed(&app).await?;

    let created = create_order(&shopper, &payment).await;
    created.assert_ok();
    let paypal_order = id_of(&created);
    assert_eq!(paypal_order, "PAYPAL-ORDER-1");

    http.assert_sent(|request| {
        request.url().ends_with("/v2/checkout/orders")
            && request.header("paypal-request-id") == Some(format!("{}-1", payment.reference).as_str())
    });
    let sent = paypal.order(&paypal_order);
    let unit = &sent["purchase_units"][0];
    assert_eq!(sent["intent"], "CAPTURE");
    assert_eq!(unit["custom_id"], payment.reference.as_str());
    assert_eq!(unit["invoice_id"], payment.reference.as_str());
    assert_eq!(unit["amount"]["currency_code"], "EUR");
    assert_eq!(unit["payee"]["merchant_id"], "SHOPMERCHANT");
    assert_eq!(
        rusty_register_paypal::money::parse(unit["amount"]["value"].as_str().unwrap(), 2),
        Some(payment.amount)
    );
    let breakdown = &unit["amount"]["breakdown"];
    if !breakdown.is_null() {
        let part = |name: &str| {
            breakdown[name]["value"]
                .as_str()
                .and_then(|value| rusty_register_paypal::money::parse(value, 2))
                .unwrap_or(0)
        };
        assert_eq!(
            part("item_total") + part("shipping") + part("tax_total") + part("handling") - part("discount"),
            payment.amount,
            "{breakdown}"
        );
    }
    assert_eq!(
        reload(&order, &payment).await?.1.paypal_order_id.as_deref(),
        Some(paypal_order.as_str())
    );

    // The shopper clicks again: the same PayPal order.
    let again = create_order(&shopper, &payment).await;
    again.assert_ok();
    assert_eq!(id_of(&again), paypal_order);
    assert_eq!(paypal.state().created, 1);

    paypal.approve(&paypal_order);
    let captured = capture(&shopper, &payment, &paypal_order).await;
    captured.assert_ok();
    assert!(
        captured.json()["redirect_url"]
            .as_str()
            .is_some_and(|url| url.ends_with(&payment.reference))
    );
    http.assert_sent(|request| {
        request.url().ends_with("/capture")
            && request.header("paypal-request-id")
                == Some(format!("{}-capture-{paypal_order}", payment.reference).as_str())
    });
    assert_settled_once(&order, &payment, "CAPTURE-1").await?;
    let paid = reload(&order, &payment).await?.1;
    assert_eq!(paid.payer_id.as_deref(), Some("PAYER123"));

    // The button's second call, or a retry, pays nothing more.
    capture(&shopper, &payment, &paypal_order).await.assert_ok();
    assert_eq!(paypal.state().captures, 1);
    assert_settled_once(&order, &payment, "CAPTURE-1").await?;

    // A paid payment opens no PayPal order, and its page leads to the confirmation.
    create_order(&shopper, &payment).await.assert_status(409);
    shopper
        .get(&path_of(&page))
        .await
        .assert_redirect_contains("/checkout/onepage/success");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_capture_of_another_paypal_order_pays_nothing(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;
    let paypal_order = id_of(&create_order(&shopper, &payment).await);
    paypal.approve(&paypal_order);

    // A PayPal order the shopper paid elsewhere, for something cheaper.
    let mut foreign = paypal.order(&paypal_order);
    foreign["id"] = json!("FOREIGN-ORDER");
    foreign["purchase_units"][0]["amount"]["value"] = json!("1.00");
    paypal.set_order("FOREIGN-ORDER", foreign);

    capture(&shopper, &payment, "FOREIGN-ORDER").await.assert_status(409);
    capture(&shopper, &payment, "").await.assert_status(409);
    assert_eq!(paypal.state().captures, 0);
    assert_unpaid(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_order_the_shopper_did_not_approve_is_not_captured(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;
    let paypal_order = id_of(&create_order(&shopper, &payment).await);

    capture(&shopper, &payment, &paypal_order).await.assert_status(409);
    assert_eq!(paypal.state().captures, 0);
    assert_unpaid(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_paypal_order_changed_to_another_amount_pays_nothing(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;
    let paypal_order = id_of(&create_order(&shopper, &payment).await);
    paypal.approve(&paypal_order);

    let mut changed = paypal.order(&paypal_order);
    changed["purchase_units"][0]["amount"] = json!({ "currency_code": "EUR", "value": "1.00" });
    paypal.set_order(&paypal_order, changed);

    capture(&shopper, &payment, &paypal_order).await.assert_status(409);
    assert_eq!(paypal.state().captures, 0);
    assert_unpaid(&order, &payment).await?;
    assert!(
        notifications_of(&payment)
            .await?
            .iter()
            .any(|notification| notification.outcome == "amount_mismatch")
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_paypal_order_in_another_currency_pays_nothing(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;
    let paypal_order = id_of(&create_order(&shopper, &payment).await);
    paypal.approve(&paypal_order);

    let mut changed = paypal.order(&paypal_order);
    changed["purchase_units"][0]["amount"]["currency_code"] = json!("USD");
    paypal.set_order(&paypal_order, changed);

    capture(&shopper, &payment, &paypal_order).await.assert_status(409);
    assert_unpaid(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_paypal_order_paying_another_merchant_pays_nothing(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;
    let paypal_order = id_of(&create_order(&shopper, &payment).await);
    paypal.approve(&paypal_order);

    let mut changed = paypal.order(&paypal_order);
    changed["purchase_units"][0]["payee"] = json!({ "merchant_id": "SOMEONEELSE" });
    paypal.set_order(&paypal_order, changed);

    capture(&shopper, &payment, &paypal_order).await.assert_status(409);
    assert_eq!(paypal.state().captures, 0);
    assert_unpaid(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_order_paypal_creates_for_another_amount_is_refused(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    paypal.state().tamper_amount = Some("0.01".to_owned());
    let (shopper, _, order, payment) = placed(&app).await?;

    create_order(&shopper, &payment).await.assert_status(409);
    assert_eq!(reload(&order, &payment).await?.1.paypal_order_id, None);
    assert_unpaid(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_declined_card_lets_the_shopper_try_again(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;
    let paypal_order = id_of(&create_order(&shopper, &payment).await);
    paypal.approve(&paypal_order);
    paypal.state().decline_next = true;

    let declined = capture(&shopper, &payment, &paypal_order).await;
    declined.assert_status(422);
    assert_eq!(declined.json()["declined"], true);
    assert_unpaid(&order, &payment).await?;

    // Another card in PayPal's window: the same PayPal order is captured.
    capture(&shopper, &payment, &paypal_order).await.assert_ok();
    assert_settled_once(&order, &payment, "CAPTURE-1").await
}

#[laravel::test(app = enabled)]
async fn a_capture_whose_answer_was_lost_is_found_not_made_again(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;
    let paypal_order = id_of(&create_order(&shopper, &payment).await);
    paypal.approve(&paypal_order);
    paypal.state().lose_next_capture_answer = true;

    capture(&shopper, &payment, &paypal_order).await.assert_status(502);
    assert_eq!(paypal.state().captures, 1, "PayPal made the capture");
    assert_unpaid(&order, &payment).await?;

    // The button retries: PayPal's order is captured, and the payment is settled with it.
    capture(&shopper, &payment, &paypal_order).await.assert_ok();
    assert_eq!(paypal.state().captures, 1, "no second capture");
    assert_settled_once(&order, &payment, "CAPTURE-1").await
}

#[laravel::test(app = enabled)]
async fn a_lost_capture_is_also_settled_when_the_button_asks_for_an_order_again(
    app: Application,
) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;
    let paypal_order = id_of(&create_order(&shopper, &payment).await);
    paypal.approve(&paypal_order);
    paypal.state().lose_next_capture_answer = true;
    capture(&shopper, &payment, &paypal_order).await.assert_status(502);

    create_order(&shopper, &payment).await.assert_status(409);
    assert_eq!(paypal.state().created, 1);
    assert_settled_once(&order, &payment, "CAPTURE-1").await
}

#[laravel::test(app = enabled)]
async fn a_capture_held_for_review_waits(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    paypal.state().capture_status = "PENDING".to_owned();
    let (shopper, page, order, payment) = placed(&app).await?;
    let paypal_order = id_of(&create_order(&shopper, &payment).await);
    paypal.approve(&paypal_order);

    let pending = capture(&shopper, &payment, &paypal_order).await;
    pending.assert_status(202);
    assert_eq!(pending.json()["pending"], true);
    assert_unpaid(&order, &payment).await?;
    assert_eq!(
        reload(&order, &payment).await?.1.paypal_status.as_deref(),
        Some("PENDING: PENDING_REVIEW")
    );
    shopper
        .get(&path_of(&page))
        .await
        .assert_ok()
        .assert_see("data-paypal-pending");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_voided_paypal_order_is_replaced_under_a_new_key(app: Application) -> laravel::Result<()> {
    let (paypal, http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;
    let first = id_of(&create_order(&shopper, &payment).await);

    let mut voided = paypal.order(&first);
    voided["status"] = json!("VOIDED");
    paypal.set_order(&first, voided);

    let second = id_of(&create_order(&shopper, &payment).await);
    assert_ne!(first, second);
    http.assert_sent(|request| {
        request.header("paypal-request-id") == Some(format!("{}-2", payment.reference).as_str())
    });
    let current = reload(&order, &payment).await?.1;
    assert_eq!(current.attempt, 2);
    assert_eq!(current.paypal_order_id.as_deref(), Some(second.as_str()));

    capture(&shopper, &payment, &first).await.assert_status(409);
    paypal.approve(&second);
    capture(&shopper, &payment, &second).await.assert_ok();
    assert_settled_once(&order, &payment, "CAPTURE-1").await
}

#[laravel::test(app = enabled)]
async fn concurrent_clicks_open_one_paypal_order(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;

    // Two clicks race past the payment's empty PayPal order: PayPal answers both with the order
    // of the same idempotency key, and the payment keeps one.
    let (one, two) = tokio::join!(create_order(&shopper, &payment), create_order(&shopper, &payment));
    one.assert_ok();
    two.assert_ok();
    assert_eq!(id_of(&one), id_of(&two));
    assert_eq!(paypal.state().created, 1);
    assert_eq!(
        reload(&order, &payment).await?.1.paypal_order_id.as_deref(),
        Some(id_of(&one).as_str())
    );

    let paypal_order = id_of(&one);
    paypal.approve(&paypal_order);
    let (first, second) = tokio::join!(
        capture(&shopper, &payment, &paypal_order),
        capture(&shopper, &payment, &paypal_order)
    );
    first.assert_ok();
    second.assert_ok();
    assert_eq!(paypal.state().captures, 1);
    assert_settled_once(&order, &payment, "CAPTURE-1").await
}

#[laravel::test(app = enabled)]
async fn credentials_paypal_refuses_are_reported_to_the_shopper(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    paypal.state().invalid_client = true;
    let (shopper, _, order, payment) = placed(&app).await?;

    let refused = create_order(&shopper, &payment).await;
    refused.assert_status(502);
    assert!(
        refused.json()["message"]
            .as_str()
            .is_some_and(|message| message.contains("configuration issue")),
        "{}",
        refused.text()
    );
    assert!(!refused.text().contains(mock::CLIENT_SECRET));
    assert_unpaid(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = standard_only)]
async fn a_disabled_smart_button_answers_nothing(app: Application) -> laravel::Result<()> {
    let (_paypal, http) = mock::paypal();
    sell_in("EUR").await?;
    let shopper = Shopper::new(&app);

    shopper
        .post_json(
            "/paypal/smart-button/pay/PP00000000000000000000000000000000/orders",
            json!({}),
        )
        .await
        .assert_status(404);
    let config = shopper.get("/paypal/smart-button/config").await;
    config.assert_ok();
    assert_eq!(config.json()["available"], false);
    http.assert_nothing_sent();

    Ok(())
}

/// The Smart Button's calls take only its own payments.
#[laravel::test(app = enabled)]
async fn a_smart_button_payment_of_a_standard_order_is_not_found(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    sell_in("EUR").await?;
    let product = product(&app, "10.00").await?;
    let (shopper, _, _, payment) = order_with(&app, &product, crate::support::STANDARD).await?;

    create_order(&shopper, &payment).await.assert_status(404);
    shopper
        .get(&format!("/paypal/smart-button/pay/{}", payment.reference))
        .await
        .assert_status(404);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_config_endpoint_serves_a_button_embedded_in_checkout(app: Application) -> laravel::Result<()> {
    let (_paypal, http) = mock::paypal();
    sell_in("EUR").await?;
    let product = product(&app, "10.00").await?;
    let shopper = Shopper::new(&app);
    shopper.prepare(&product).await?;

    let config = shopper.get("/paypal/smart-button/config").await;
    config.assert_ok();
    let body: Value = config.json();
    assert_eq!(body["available"], true);
    assert_eq!(body["currency"], "EUR");
    assert!(body["sdk_url"].as_str().is_some_and(|url| url.contains(CLIENT_ID)));
    assert!(!config.text().contains(mock::CLIENT_SECRET));

    // The embedded button places the order through the core, then pays it here.
    shopper.choose(SMART_BUTTON).await.assert_ok();
    let page = shopper.place_order().await?;
    assert!(path_of(&page).starts_with("/paypal/smart-button/pay/"));
    http.assert_nothing_sent();

    // The assets the embed loads are the plugin's own.
    app.get("/vendor/paypal/smart-button.js").await.assert_ok();
    app.get("/vendor/paypal/images/paypal.png").await.assert_ok();

    Ok(())
}
