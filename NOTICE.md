# Notices

rusty-register-paypal is a plugin for [Rusty Register](https://github.com/cieplik206/rusty-register), an independent Rust port of [Bagisto](https://bagisto.com) 2.5.1. Neither is affiliated with or endorsed by Webkul Software or PayPal.

## Bagisto

Parts of this plugin are derived from Bagisto 2.5.1 (its `Webkul\Paypal` package), © 2010–2025 Webkul Software, MIT licensed, as ported to Rust in Rusty Register:

- the PayPal Standard form fields and the IPN handling, and the Smart Button's order and capture flow;
- the translations under `resources/lang` (the method titles and messages);
- `public/images/paypal.png`, the logo Bagisto shows for the PayPal methods.

See `LICENSE-BAGISTO.md`.

## PayPal

PayPal and the PayPal logo are trademarks of PayPal, Inc. They are used here only to name and show the payment service the plugin connects to. The PayPal JavaScript SDK is loaded from PayPal at runtime and is not distributed with this plugin.
