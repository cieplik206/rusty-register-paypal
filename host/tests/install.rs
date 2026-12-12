//! The installed plugin in the host: off by default, then a simple product bought with each
//! method through the storefront's checkout, on the host's migrated PostgreSQL database. PayPal
//! is faked at the HTTP client. The host installs no other payment package and the core ships no
//! method, so with PayPal off checkout has nothing to offer.

#[path = "../../tests/paypal/local_method.rs"]
#[allow(dead_code)]
mod local_method;
#[path = "../../tests/paypal/mock.rs"]
#[allow(dead_code)]
mod mock;
#[path = "../../tests/paypal/support.rs"]
#[allow(dead_code)]
mod support;

use laravel::testing::prelude::*;
use serde_json::json;

use support::{
    FOREIGN, SMART_BUTTON, STANDARD, Shopper, assert_nothing_to_pay_with, assert_settled_once, order_with, path_of,
    paypal_envs, product, sell_in,
};

fn host(envs: Vec<(String, String)>) -> Application {
    let database = std::env::var("TEST_DATABASE_URL").ok();

    host::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(database.iter().map(|url| ("DATABASE_URL", url.as_str())))
        .with_envs([
            ("APP_ENV", "testing"),
            ("BCRYPT_ROUNDS", "4"),
            ("BROADCAST_CONNECTION", "discard"),
            ("CACHE_STORE", "memory"),
            ("FEATURE_STORE", "memory"),
            ("MAIL_MAILER", "log"),
            ("OTEL_SDK_DISABLED", "true"),
            ("QUEUE_CONNECTION", "sync"),
            ("SEARCH_ENGINE", "database"),
            ("SESSION_DRIVER", "memory"),
            ("SMS_SENDER", "log"),
            ("WORKFLOW_STORE", "memory"),
        ])
        .with_envs(envs)
        .refresh_database()
        .seed_once(rusty_register::seeders::bagisto)
        .create()
}

/// The host as installed: no `PAYPAL_*` settings at all.
fn installed() -> Application {
    host(Vec::new())
}

/// Both methods enabled, for PayPal's sandbox.
fn enabled() -> Application {
    host(paypal_envs(&[]))
}

#[laravel::test(app = installed)]
async fn the_installed_plugin_stays_out_of_checkout_until_enabled(app: Application) -> laravel::Result<()> {
    app.assert_database_count("paypal_payments", 0).await;
    sell_in("EUR").await?;
    let product = product(&app, "19.99").await?;
    let shopper = Shopper::new(&app);

    let listed = shopper.prepare(&product).await?;
    assert!(listed.is_empty(), "no method is offered: {listed:?}");

    let mut refused = vec![STANDARD, SMART_BUTTON];
    refused.extend(FOREIGN);
    assert_nothing_to_pay_with(&shopper, &refused).await?;
    app.assert_database_count("orders", 0).await;
    app.assert_database_count("paypal_payments", 0).await;
    println!("EVIDENCE scenario=host-disabled methods=0 orders=0");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_simple_product_is_bought_with_paypal_standard(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    sell_in("EUR").await?;
    let product = product(&app, "19.99").await?;

    let (shopper, page, order, payment) = order_with(&app, &product, STANDARD).await?;
    shopper
        .get(&path_of(&page))
        .await
        .assert_ok()
        .assert_see("data-paypal-standard-form");

    let body = format!(
        "txn_type=cart&payment_status=Completed&txn_id=TXN-HOST&invoice={reference}&custom={reference}&mc_gross={amount}&mc_currency=EUR&receiver_email={business}&test_ipn=1",
        reference = payment.reference,
        amount = rusty_register_paypal::money::format(payment.amount, 2),
        business = rusty_register::support::routes::urlencode(mock::BUSINESS),
    );
    let ipn = app
        .post("/paypal/standard/notify")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .await;
    ipn.assert_ok();
    assert_eq!(ipn.json()["status"], "order_settled");
    assert_settled_once(&order, &payment, "TXN-HOST").await
}

#[laravel::test(app = enabled)]
async fn a_simple_product_is_bought_with_the_smart_button(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    sell_in("EUR").await?;
    let product = product(&app, "19.99").await?;

    let (shopper, page, order, payment) = order_with(&app, &product, SMART_BUTTON).await?;
    let base = path_of(&page);
    shopper
        .get(&base)
        .await
        .assert_ok()
        .assert_see("data-paypal-smart-button");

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
