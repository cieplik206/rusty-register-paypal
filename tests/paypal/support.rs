//! The storefront the tests shop in: the core and this plugin only, a channel selling in a
//! currency PayPal takes, a simple product created through the admin catalog, and a guest who
//! checks out through the storefront's API.

use std::sync::Mutex;

use laravel::Application;
use laravel::db::{self, col};
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::testing::{TestRequest, TestResponse};
use rusty_register::http::auth;
use rusty_register::models::core::{Channel, Currency};
use rusty_register::models::product::Product;
use rusty_register::models::sales::{Invoice, Order, OrderTransaction};
use rusty_register::models::user::Admin;
use rusty_register::support::routes;
use rusty_register::support::translator::trans;
use rusty_register_paypal::PaypalServiceProvider;
use rusty_register_paypal::models::{PaypalNotification, PaypalPayment};
use serde_json::{Value, json};

use crate::local_method::LocalMethodProvider;
use crate::mock::{BUSINESS, CLIENT_ID, CLIENT_SECRET};

pub const STANDARD: &str = "paypal_standard";
pub const SMART_BUTTON: &str = "paypal_smart_button";
pub const MERCHANT: &str = "SHOPMERCHANT";

/// Codes of payment methods whose packages no test installs: the core ships none of them.
pub const FOREIGN: [&str; 3] = ["cashondelivery", "moneytransfer", "stripe"];

/// Both methods enabled and configured for PayPal's sandbox, with `envs` over them.
pub fn paypal_envs(envs: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = vec![
        ("PAYPAL_STANDARD_ENABLED".into(), "true".into()),
        ("PAYPAL_SMART_BUTTON_ENABLED".into(), "true".into()),
        ("PAYPAL_SANDBOX".into(), "true".into()),
        ("PAYPAL_STANDARD_BUSINESS_ACCOUNT".into(), BUSINESS.into()),
        ("PAYPAL_CLIENT_ID".into(), CLIENT_ID.into()),
        ("PAYPAL_CLIENT_SECRET".into(), CLIENT_SECRET.into()),
        ("PAYPAL_MERCHANT_ID".into(), MERCHANT.into()),
    ];

    for (name, value) in envs {
        all.retain(|(existing, _)| existing != name);
        all.push(((*name).into(), (*value).into()));
    }

    all
}

pub fn storefront(envs: &[(&str, &str)]) -> Application {
    shop(paypal_envs(envs), false)
}

/// The core with this plugin and, when `local_method`, the tests' own [`LocalMethod`] next to it.
///
/// [`LocalMethod`]: crate::local_method::LocalMethod
pub fn shop(envs: Vec<(String, String)>, local_method: bool) -> Application {
    rusty_register::testing::configure()
        .with_providers(|providers| {
            providers.add(PaypalServiceProvider);
            if local_method {
                providers.add(LocalMethodProvider);
            }
        })
        .with_envs(envs)
        .create()
}

/// Both methods enabled and configured.
pub fn enabled() -> Application {
    storefront(&[])
}

/// The account and REST app, without enabling either method.
fn account_only() -> Vec<(String, String)> {
    vec![
        ("PAYPAL_STANDARD_BUSINESS_ACCOUNT".to_owned(), BUSINESS.to_owned()),
        ("PAYPAL_CLIENT_ID".to_owned(), CLIENT_ID.to_owned()),
        ("PAYPAL_CLIENT_SECRET".to_owned(), CLIENT_SECRET.to_owned()),
    ]
}

/// Installed, nothing enabled: the plugin's defaults. No other payment package is installed.
pub fn installed() -> Application {
    shop(account_only(), false)
}

/// Installed, nothing enabled, next to the tests' own method.
pub fn installed_with_local_method() -> Application {
    shop(account_only(), true)
}

/// Both methods enabled and configured, next to the tests' own method.
pub fn enabled_with_local_method() -> Application {
    shop(paypal_envs(&[]), true)
}

/// Enabled, without an account or REST app.
pub fn unconfigured() -> Application {
    storefront(&[
        ("PAYPAL_STANDARD_BUSINESS_ACCOUNT", ""),
        ("PAYPAL_CLIENT_ID", ""),
        ("PAYPAL_CLIENT_SECRET", ""),
    ])
}

/// PayPal Standard only.
pub fn standard_only() -> Application {
    storefront(&[("PAYPAL_SMART_BUTTON_ENABLED", "false")])
}

/// The Smart Button only.
pub fn smart_button_only() -> Application {
    storefront(&[("PAYPAL_STANDARD_ENABLED", "false")])
}

/// Both enabled, taking PLN only.
pub fn pln_only() -> Application {
    storefront(&[("PAYPAL_ACCEPTED_CURRENCIES", "PLN")])
}

/// Both enabled, with the merchant's PayPal id checked on every IPN.
pub fn with_receiver_id() -> Application {
    storefront(&[("PAYPAL_STANDARD_RECEIVER_ID", "RECEIVER1")])
}

/// Enabled, with the account and the REST app read from the admin's saved settings.
pub fn stored_settings() -> Application {
    storefront(&[
        ("PAYPAL_STANDARD_BUSINESS_ACCOUNT", ""),
        ("PAYPAL_CLIENT_ID", ""),
        ("PAYPAL_CLIENT_SECRET", ""),
        ("PAYPAL_MERCHANT_ID", ""),
    ])
}

/// Also answering at the core's former IPN address; the tests' own method places the order
/// that stands in for one of the core's former built-in PayPal.
pub fn legacy_ipn() -> Application {
    shop(paypal_envs(&[("PAYPAL_STANDARD_LEGACY_IPN_ROUTE", "true")]), true)
}

/// The default channel sells in `code`, created when the store does not have it yet.
pub async fn sell_in(code: &str) -> laravel::Result<()> {
    let currency = match Currency::query().filter(Currency::code.eq(code)).first().await? {
        Some(currency) => currency,
        None => {
            create!(Currency {
                code: code.to_owned(),
                name: code.to_owned(),
                symbol: Some(code.to_owned()),
                currency_position: None,
            })
            .await?
        }
    };

    let mut channel = Channel::query()
        .filter(Channel::code.eq("default"))
        .first()
        .await?
        .expect("the default channel");
    let channel_id = channel.id;
    update!(channel {
        base_currency_id: currency.id
    })
    .await?;

    db::table("channel_currencies")
        .filter(col("channel_id").eq(channel_id))
        .delete()
        .await?;
    db::table("channel_currencies")
        .insert(
            db::Values::new()
                .set("channel_id", channel_id)
                .set("currency_id", currency.id),
        )
        .await?;

    Ok(())
}

/// Saves a setting as the admin's configuration page does, for every channel and locale.
pub async fn save_setting(code: &str, value: &str) -> laravel::Result<()> {
    db::table("core_config")
        .insert(
            db::Values::new()
                .set("code", code)
                .set("value", value)
                .set("channel_code", None::<String>)
                .set("locale_code", None::<String>),
        )
        .await?;

    Ok(())
}

/// A simple product, priced in the channel's currency, created and filled in by an admin through
/// the catalog's endpoints, with stock in the default inventory source.
pub async fn product(app: &Application, price: &str) -> laravel::Result<Product> {
    let admin = Admin::factory().create().await?;
    let session = json!({ auth::admin::SESSION_KEY: admin.id });
    let sku = format!("paypal-test-{}", laravel::str::uuid().simple());

    app.post(routes::url("admin.catalog.products.store", vec![])?)
        .with_session(session.clone())
        .header("accept", "application/json")
        .json(json!({ "type": "simple", "attribute_family_id": 1, "sku": sku }))
        .await
        .assert_successful();

    let product = Product::query()
        .filter(Product::sku.eq(sku.as_str()))
        .first()
        .await?
        .expect("the product is created");

    app.put(routes::url("admin.catalog.products.update", vec![product.id.into()])?)
        .with_session(session)
        .json(json!({
            "sku": sku,
            "url_key": sku,
            "name": "PayPal test product",
            "short_description": "A product for PayPal tests.",
            "description": "A product for PayPal tests.",
            "price": price,
            "weight": 1,
            "channel": "default",
            "locale": "en",
            "status": 1,
            "visible_individually": 1,
            "new": 0,
            "featured": 0,
            "guest_checkout": 1,
            "inventories": { "1": 100 },
        }))
        .await
        .assert_redirect();

    Ok(product)
}

/// A guest shopping in one browser session.
pub struct Shopper<'a> {
    app: &'a Application,
    session: Mutex<Option<String>>,
    /// The buy now cart's token, sent with every checkout call once set.
    buy_now: Mutex<Option<String>>,
}

impl<'a> Shopper<'a> {
    pub fn new(app: &'a Application) -> Self {
        Self {
            app,
            session: Mutex::new(None),
            buy_now: Mutex::new(None),
        }
    }

    fn cookie_name(&self) -> String {
        self.app.config().session.cookie.clone()
    }

    fn keep(&self, response: TestResponse) -> TestResponse {
        if let Some(session) = response.cookie(&self.cookie_name()) {
            *self.session.lock().unwrap() = Some(session);
        }
        response
    }

    fn with_session(&self, request: TestRequest) -> TestRequest {
        match self.session.lock().unwrap().clone() {
            Some(session) => request.cookie(&self.cookie_name(), session),
            None => request,
        }
    }

    pub async fn get(&self, url: &str) -> TestResponse {
        let request = self.with_session(self.app.get(url));
        self.keep(request.await)
    }

    pub async fn post_json(&self, url: &str, mut body: Value) -> TestResponse {
        if let Some(token) = self.buy_now.lock().unwrap().clone()
            && body.get("buy_now").is_none()
        {
            body["buy_now"] = json!(token);
        }
        let request = self.with_session(self.app.post(url).header("accept", "application/json").json(body));
        self.keep(request.await)
    }

    /// The product in the cart (or bought now), the address and free shipping. Returns the codes
    /// checkout lists for payment.
    pub async fn prepare(&self, product: &Product) -> laravel::Result<Vec<String>> {
        self.add(product, false).await?;
        self.address_and_shipping().await
    }

    /// The product bought now: a cart of its own, outside the shopper's cart.
    pub async fn prepare_buy_now(&self, product: &Product) -> laravel::Result<Vec<String>> {
        let cart_id = self.add(product, true).await?;
        *self.buy_now.lock().unwrap() = Some(rusty_register::checkout::cart::buy_now_token(cart_id)?);
        self.address_and_shipping().await
    }

    async fn add(&self, product: &Product, buy_now: bool) -> laravel::Result<u32> {
        let added = self
            .post_json(
                &routes::url("shop.api.checkout.cart.store", vec![])?,
                json!({ "product_id": product.id, "quantity": 1, "is_buy_now": u8::from(buy_now) }),
            )
            .await;
        added.assert_ok();

        Ok(added.json()["data"]["id"].as_u64().unwrap_or_default() as u32)
    }

    async fn address_and_shipping(&self) -> laravel::Result<Vec<String>> {
        let address = json!({
            "first_name": "Jan",
            "last_name": "Testowy",
            "email": "shopper@example.test",
            "address": ["ul. Testowa 1"],
            "city": "Warszawa",
            "postcode": "00-001",
            "phone": "500600700",
            "country": "PL",
            "state": "MZ",
        });
        let mut billing = address.clone();
        billing["use_for_shipping"] = json!(true);

        self.post_json(
            &routes::url("shop.checkout.onepage.addresses.store", vec![])?,
            json!({ "billing": billing, "shipping": address }),
        )
        .await
        .assert_ok();

        let methods = self
            .post_json(
                &routes::url("shop.checkout.onepage.shipping_methods.store", vec![])?,
                json!({ "shipping_method": "flatrate_flatrate" }),
            )
            .await;
        methods.assert_ok();

        Ok(methods.json()["payment_methods"]
            .as_array()
            .map(|methods| {
                methods
                    .iter()
                    .filter_map(|method| method["method"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default())
    }

    pub async fn choose(&self, method: &str) -> TestResponse {
        let url = routes::url("shop.checkout.onepage.payment_methods.store", vec![]).unwrap();
        self.post_json(&url, json!({ "payment": { "method": method } })).await
    }

    /// Places the order; returns where checkout sends the shopper.
    pub async fn place_order(&self) -> laravel::Result<String> {
        let response = self.place_order_response().await?;
        response.assert_ok();

        Ok(response.json()["data"]["redirect_url"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    pub async fn place_order_response(&self) -> laravel::Result<TestResponse> {
        Ok(self
            .post_json(&routes::url("shop.checkout.onepage.orders.store", vec![])?, json!({}))
            .await)
    }
}

/// The shopper has nothing to pay with: each of `refused` is refused when chosen, and placing the
/// order is refused for want of a method, with no order and no PayPal payment created.
pub async fn assert_nothing_to_pay_with(shopper: &Shopper<'_>, refused: &[&str]) -> laravel::Result<()> {
    let orders = Order::query().get().await?.len();
    let payments = PaypalPayment::query().get().await?.len();

    for code in refused {
        shopper.choose(code).await.assert_status(403);
    }
    shopper
        .place_order_response()
        .await?
        .assert_status(500)
        .assert_json_path("message", trans("shop::app.checkout.cart.specify-payment-method", &[]));

    assert_eq!(Order::query().get().await?.len(), orders, "no order is placed");
    assert_eq!(
        PaypalPayment::query().get().await?.len(),
        payments,
        "no PayPal payment is opened"
    );

    Ok(())
}

/// The path of a URL, without the scheme, host and query.
pub fn path_of(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or_default();
    match without_query.split_once("://") {
        Some((_, rest)) => rest
            .find('/')
            .map(|at| rest[at..].to_owned())
            .unwrap_or_else(|| "/".to_owned()),
        None => without_query.to_owned(),
    }
}

/// The order checkout placed for the payment page, and its PayPal payment.
pub async fn order_of(page_url: &str) -> laravel::Result<(Order, PaypalPayment)> {
    let path = path_of(page_url);
    let reference = path.rsplit('/').next().unwrap_or_default();
    let payment = PaypalPayment::query()
        .filter(PaypalPayment::reference.eq(reference))
        .first()
        .await?
        .expect("checkout opened a PayPal payment");
    let order = Order::find_or_fail(u32::try_from(payment.order_id).unwrap()).await?;

    Ok((order, payment))
}

/// A guest's order of one product placed with the method: the shopper, the payment page, the
/// order and its payment.
pub async fn order_with<'a>(
    app: &'a Application,
    product: &Product,
    method: &str,
) -> laravel::Result<(Shopper<'a>, String, Order, PaypalPayment)> {
    let shopper = Shopper::new(app);
    let listed = shopper.prepare(product).await?;
    assert!(
        listed.contains(&method.to_owned()),
        "checkout lists {method}: {listed:?}"
    );
    shopper.choose(method).await.assert_ok();
    let page = shopper.place_order().await?;
    let (order, payment) = order_of(&page).await?;

    Ok((shopper, page, order, payment))
}

pub async fn transactions_of(order: &Order) -> laravel::Result<Vec<OrderTransaction>> {
    OrderTransaction::query()
        .filter(OrderTransaction::order_id.eq(order.id))
        .get()
        .await
}

pub async fn invoices_of(order: &Order) -> laravel::Result<Vec<Invoice>> {
    Invoice::query().filter(Invoice::order_id.eq(order.id)).get().await
}

pub async fn notifications_of(payment: &PaypalPayment) -> laravel::Result<Vec<PaypalNotification>> {
    PaypalNotification::query()
        .filter(PaypalNotification::payment_id.eq(payment.id))
        .order_by(PaypalNotification::id)
        .get()
        .await
}

/// The order and its payment as the database holds them now.
pub async fn reload(order: &Order, payment: &PaypalPayment) -> laravel::Result<(Order, PaypalPayment)> {
    Ok((
        Order::find_or_fail(order.id).await?,
        PaypalPayment::find_or_fail(payment.id).await?,
    ))
}

/// The order is paid once: the payment completed with `transaction`, the order processing, one
/// invoice and one transaction for the order's total.
pub async fn assert_settled_once(order: &Order, payment: &PaypalPayment, transaction: &str) -> laravel::Result<()> {
    let (order, payment) = reload(order, payment).await?;

    assert_eq!(payment.status, PaypalPayment::COMPLETED);
    assert_eq!(payment.transaction_id.as_deref(), Some(transaction));
    assert!(payment.completed_at.is_some());
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PROCESSING));

    let transactions = transactions_of(&order).await?;
    assert_eq!(transactions.len(), 1, "one transaction");
    assert_eq!(transactions[0].transaction_id, transaction);
    assert_eq!(transactions[0].payment_method.as_deref(), Some(payment.method.as_str()));

    let invoices = invoices_of(&order).await?;
    assert_eq!(invoices.len(), 1, "one invoice");
    assert_eq!(invoices[0].grand_total, order.grand_total);

    println!(
        "EVIDENCE order=#{} method={} amount={} {} payment={} transaction={} order_status={} invoices={} transactions={}",
        order.increment_id,
        payment.method,
        payment.amount,
        payment.currency,
        payment.status,
        transaction,
        order.status.unwrap_or_default(),
        invoices.len(),
        transactions.len(),
    );

    Ok(())
}

/// Nothing paid: the payment pending, the order awaiting payment, no invoice and no transaction.
pub async fn assert_unpaid(order: &Order, payment: &PaypalPayment) -> laravel::Result<()> {
    let (order, payment) = reload(order, payment).await?;

    assert_eq!(payment.status, PaypalPayment::PENDING);
    assert_eq!(payment.transaction_id, None);
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert!(transactions_of(&order).await?.is_empty(), "no transaction");
    assert!(invoices_of(&order).await?.is_empty(), "no invoice");

    Ok(())
}

/// The value of an attribute the html writes after `prefix`.
pub fn attribute_after(html: &str, prefix: &str) -> Option<String> {
    let start = html.find(prefix)? + prefix.len();
    let end = html[start..].find('"')? + start;
    Some(html[start..end].to_owned())
}
