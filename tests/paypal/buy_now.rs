//! Buy now: the product bought outside the shopper's cart, through the same checkout, paid with
//! either method, and the shopper's own cart left as it was.

use laravel::testing::prelude::*;
use rusty_register::models::checkout::Cart;
use serde_json::json;

use crate::mock;
use crate::support::{
    SMART_BUTTON, STANDARD, Shopper, assert_settled_once, enabled, order_of, path_of, product, sell_in,
};

async fn bought_now<'a>(
    app: &'a Application,
    method: &str,
) -> laravel::Result<(
    Shopper<'a>,
    String,
    rusty_register::models::sales::Order,
    rusty_register_paypal::models::PaypalPayment,
)> {
    sell_in("EUR").await?;
    let product = product(app, "15.00").await?;
    let shopper = Shopper::new(app);
    let listed = shopper.prepare_buy_now(&product).await?;
    assert!(listed.contains(&method.to_owned()), "{listed:?}");
    shopper.choose(method).await.assert_ok();
    let page = shopper.place_order().await?;
    assert!(page.contains("buy_now="), "checkout keeps the buy now token: {page}");
    let (order, payment) = order_of(&page).await?;

    let cart = Cart::find_or_fail(u32::try_from(order.cart_id.unwrap()).unwrap()).await?;
    assert_eq!(cart.is_buy_now, Some(true));

    Ok((shopper, page, order, payment))
}

#[laravel::test(app = enabled)]
async fn a_product_bought_now_is_paid_with_paypal_standard(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    let (shopper, page, order, payment) = bought_now(&app, STANDARD).await?;

    shopper
        .get(&page)
        .await
        .assert_ok()
        .assert_see("data-paypal-standard-form");

    let body = format!(
        "txn_type=cart&payment_status=Completed&txn_id=TXN-BUY-NOW&invoice={reference}&custom={reference}&mc_gross={amount}&mc_currency=EUR&receiver_email={business}&test_ipn=1",
        reference = payment.reference,
        amount = rusty_register_paypal::money::format(payment.amount, 2),
        business = rusty_register::support::routes::urlencode(mock::BUSINESS),
    );
    let response = app
        .post("/paypal/standard/notify")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .await;
    response.assert_ok();
    assert_eq!(response.json()["status"], "order_settled");
    assert_settled_once(&order, &payment, "TXN-BUY-NOW").await
}

#[laravel::test(app = enabled)]
async fn a_product_bought_now_is_paid_with_the_smart_button(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, page, order, payment) = bought_now(&app, SMART_BUTTON).await?;

    shopper
        .get(&page)
        .await
        .assert_ok()
        .assert_see("data-paypal-smart-button");

    let base = path_of(&page);
    let created = shopper.post_json(&format!("{base}/orders"), json!({})).await;
    created.assert_ok();
    let paypal_order = created.json()["id"].as_str().unwrap().to_owned();
    paypal.approve(&paypal_order);
    shopper
        .post_json(&format!("{base}/capture"), json!({ "order_id": paypal_order }))
        .await
        .assert_ok();

    assert_settled_once(&order, &payment, "CAPTURE-1").await
}
