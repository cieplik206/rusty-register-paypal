//! The storefront: the core and the PayPal plugin, registered as a shop registers them.

use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use rusty_register::RustyRegisterServiceProvider;
use rusty_register_paypal::PaypalServiceProvider;

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_providers(|providers| {
            providers.add(RustyRegisterServiceProvider);
            providers.add(PaypalServiceProvider);
        })
        .with_seeders(|seeders, _| {
            seeders.discover("rusty_register");
        })
        .with_routing(|routing, _| {
            routing.channels(rusty_register::channels).health("/up");
        })
}
