//! A payment method of these tests only, for the scenarios that need a method next to PayPal:
//! the shop that also takes another method, and an order placed before this plugin was
//! installed. The core ships no payment method, and the tests depend on no other payment plugin,
//! so this one is registered by hand where a test asks for it. It is never part of the plugin.

use std::sync::Arc;

use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use rusty_register::checkout::cart::Cart;
use rusty_register::models::sales::Order;
use rusty_register::payment::gateways::{self, Gateway, GatewayFuture, Listing};
use rusty_register::support::core::{self, config};
use rusty_register::support::routes;
use serde_json::json;

/// The code the method is registered under.
pub const LOCAL: &str = "paypal_tests_local";

/// The title it is listed under.
pub const LOCAL_TITLE: &str = "Local Test Method";

/// Paid outside the store, on any cart, unless its `active` setting is switched off; the order
/// ends on the core's standard confirmation.
pub struct LocalMethod;

impl Gateway for LocalMethod {
    fn code(&self) -> &str {
        LOCAL
    }

    fn is_available<'a>(&'a self, _cart: &'a Cart) -> GatewayFuture<'a, bool> {
        Box::pin(async {
            let active = core::load()
                .await?
                .config_data(&format!("sales.payment_methods.{LOCAL}.active"));

            Ok(active.is_null() || config::is_truthy(&active))
        })
    }

    fn listing(&self) -> GatewayFuture<'_, Listing> {
        Box::pin(async {
            Ok(Listing {
                title: LOCAL_TITLE.to_owned(),
                description: "A method of the PayPal plugin's tests".to_owned(),
                image: String::new(),
                sort: 9,
            })
        })
    }

    fn checkout_redirect<'a>(&'a self, _order: &'a Order) -> GatewayFuture<'a, String> {
        Box::pin(async { routes::url("shop.checkout.onepage.success", Vec::new()) })
    }
}

/// Registers [`LocalMethod`] and declares it offline, as a manual payment package does.
pub struct LocalMethodProvider;

impl ServiceProvider for LocalMethodProvider {
    fn register(&self, app: &mut Registrar) {
        gateways::register(app, Arc::new(LocalMethod));
    }

    async fn boot(&self, _app: &Container) -> laravel::Result<()> {
        config::set(
            &format!("payment_methods.{LOCAL}"),
            json!({ "title": LOCAL_TITLE, "offline": true }),
        );

        Ok(())
    }
}
