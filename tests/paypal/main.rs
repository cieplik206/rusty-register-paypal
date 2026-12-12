//! The plugin installed in a storefront of the core, on PostgreSQL, with PayPal faked at the HTTP
//! client (`mock`): no request leaves the test. Every order goes through the storefront's own
//! checkout, which places it once and hands it to the plugin.

mod local_method;
mod mock;
mod support;

mod admin_settings;
mod availability;
mod buy_now;
mod smart_button;
mod standard;
