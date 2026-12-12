//! PayPal for Rusty Register: PayPal Standard (a redirect to PayPal, settled by IPN) and the PayPal
//! Smart Button (PayPal's buttons over the Orders v2 API), two checkout methods switched on one by
//! one with `PAYPAL_STANDARD_ENABLED` and `PAYPAL_SMART_BUTTON_ENABLED`. Both are off by default.
//!
//! ```no_run
//! # use laravel::Application;
//! Application::configure().with_providers(|providers| {
//!     providers.add(rusty_register::RustyRegisterServiceProvider);
//!     providers.add(rusty_register_paypal::PaypalServiceProvider);
//! });
//! ```

pub mod admin_settings;
pub mod client;
pub mod config;
pub mod http;
pub mod lang;
pub mod lines;
pub mod method;
pub mod models;
pub mod money;
pub mod payments;
pub mod smart_button;
pub mod standard;

use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use rusty_register::support::core::config as core_config;

pub use config::PaypalConfig;
pub use method::{Method, PaypalGateway};

laravel::db::migrations!(fn migrations = "database/migrations");

/// Registers both PayPal methods with checkout, and the plugin's tables, pages, IPN endpoint,
/// views and assets.
pub struct PaypalServiceProvider;

impl ServiceProvider for PaypalServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.migrations().add(migrations());
        app.views().namespace("paypal", laravel::embed!("resources/views"));
        app.routing().assets("paypal", laravel::embed!("public"));

        let legacy_ipn = app.config().section::<PaypalConfig>().legacy_ipn_route;
        app.routing().web(move |route| http::routes(route, legacy_ipn));

        method::register(app);
    }

    /// The admin's settings form of both methods, once every provider has registered its
    /// configuration.
    async fn boot(&self, _app: &laravel::container::Container) -> laravel::Result<()> {
        admin_settings::install();

        let settings = PaypalConfig::current();
        for (method, title, fallback) in [
            (Method::Standard, settings.standard_title, "PayPal Standard"),
            (Method::SmartButton, settings.smart_button_title, "PayPal Smart Button"),
        ] {
            let key = format!("payment_methods.{}.title", method.code());
            if core_config::get(&key).is_none() {
                let title = title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .unwrap_or(fallback);
                core_config::set(&key, title.into());
            }
        }

        Ok(())
    }
}
