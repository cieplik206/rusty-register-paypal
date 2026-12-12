# rusty-register-paypal

PayPal for [Rusty Register](https://github.com/cieplik206/rusty-register): two checkout methods that you enable separately.

| Code | Method | How the order is paid |
|---|---|---|
| `paypal_standard` | PayPal Standard | A form takes the shopper to PayPal. Only an IPN (Instant Payment Notification) that PayPal verifies settles the payment. |
| `paypal_smart_button` | PayPal Smart Button | PayPal's buttons, either on the plugin's payment page or embedded in your checkout. The Orders v2 API creates and captures the payment; a verified capture settles it. |

The codes are the same ones the core's built-in PayPal used, so existing orders, saved settings and reports keep working.

## How it works

- **The core places the order once.** Checkout creates the order in its own transaction and calls the plugin's `checkout_redirect`. The plugin opens one PayPal payment for that order in the same transaction. The payment fixes the amount, in whole minor units of the order's own currency, and records the receiving account, the sandbox or live environment and the channel. The order becomes `pending_payment`. PayPal is not called inside the transaction. If checkout places the same order again, it gets the same payment and the same local URL.
- **No currency conversion.** The order's currency is charged as it is. A method is only offered when PayPal supports the cart's currency, the shop accepts it (`PAYPAL_ACCEPTED_CURRENCIES`), and the total has no more decimals than PayPal takes in that currency (`HUF`, `JPY` and `TWD` take whole units only).
- **The return proves nothing.** When the shopper comes back from PayPal, the plugin shows a waiting page, or lets the shopper go on to the order confirmation while the order stays unpaid. Only one of these pays an order:
  - **Standard:** an IPN that PayPal confirms as `VERIFIED` by postback, in the payment's environment, for a payment (not a subscription or recurring payment), paid to the payment's account (`receiver_email` or `business`, plus `receiver_id` when `PAYPAL_STANDARD_RECEIVER_ID` is set), `Completed`, with exactly the payment's `mc_gross` and `mc_currency`.
  - **Smart Button:** a capture of the PayPal order bound to the payment. PayPal's order must carry the payment's reference, amount and currency, and the configured payee (`PAYPAL_MERCHANT_ID`); the capture must be `COMPLETED` for that amount.
- **Each order is paid once, however often PayPal or the browser repeats itself.** Settling locks the payment and the order rows. It creates one invoice and one order transaction, and moves the order to `processing`. A repeated IPN or capture is acknowledged without booking anything. A second, different payment for a paid order, or a payment for a canceled order, is flagged in an order comment instead of being booked. The database enforces unique `transaction_id`, `paypal_order_id` and `order_id`. Smart Button calls carry `PayPal-Request-Id` keys:
  - `{reference}-{attempt}` when the PayPal order is created;
  - `{reference}-capture-{order}` when it is captured.

  So a retry, a double click or a capture whose answer was lost never opens or captures a second PayPal order.
- **Every IPN and Smart Button outcome is recorded** in `paypal_notifications`: settled, already settled, refused for which reason, pending, failed.

## Requirements

- Rust 1.100 (edition 2024)
- [laravel-rust](https://crates.io/crates/laravel-rust) 0.3 and PostgreSQL
- Rusty Register from `https://github.com/cieplik206/rusty-register.git`, branch `main`, once the core no longer carries its own PayPal methods (see [Core compatibility](#core-compatibility))

## Installation

Add the plugin next to the core in your shop's `Cargo.toml`:

```toml
[dependencies]
rusty-register = { git = "https://github.com/cieplik206/rusty-register.git", branch = "main" }
rusty-register-paypal = { git = "https://github.com/cieplik206/rusty-register-paypal.git", branch = "main" }
```

Register its service provider after the core's:

```rust
use rusty_register::RustyRegisterServiceProvider;
use rusty_register_paypal::PaypalServiceProvider;

Application::configure()
    .with_providers(|providers| {
        providers.add(RustyRegisterServiceProvider);
        providers.add(PaypalServiceProvider);
    })
```

Then run the plugin's migration. It creates `paypal_payments` and `paypal_notifications`:

```bash
cargo run -- migrate --force
```

The provider registers the two checkout methods with the core's gateway registry (`rusty_register::payment::gateways`). It also brings the plugin's routes, its views (namespace `paypal::`), its assets (served under `/vendor/paypal/`) and its translations for 23 locales. None of them depend on the core's templates or on a published copy.

## Configuration

Both methods are off by default. A method is offered at checkout only when all of these hold:

- it is enabled;
- its settings are complete: a business account for Standard, a REST client id and secret for the Smart Button;
- PayPal takes the cart's currency and total.

The check runs before checkout lists the method. A method that isn't listed is refused when the shopper tries to choose it.

The settings are read from the environment. See [`examples/paypal.env.example`](examples/paypal.env.example) for every setting. A minimal sandbox setup:

```dotenv
PAYPAL_STANDARD_ENABLED=true
PAYPAL_SMART_BUTTON_ENABLED=true
PAYPAL_SANDBOX=true

# Standard
PAYPAL_STANDARD_BUSINESS_ACCOUNT=your-business-account@example.com

# Smart Button (developer.paypal.com > Apps & Credentials)
PAYPAL_CLIENT_ID=your-client-id
PAYPAL_CLIENT_SECRET=your-client-secret
```

Keep the client secret in the environment or your secret store. It never reaches the browser.

### The admin's settings form

The plugin declares both settings forms under **Configure > Sales > Payment Methods** itself, so they stay editable once the core's `config('core')` no longer has them. When the application boots, the plugin adds its two sections to `config('core')` after the core's own sections. It skips a section the core still declares, replaces nothing and adds nothing twice.

The sections match the core's former ones field for field:

- the codes `sales.payment_methods.paypal_standard.*` and `sales.payment_methods.paypal_smart_button.*`;
- the field types, including `password` for the client secret;
- channel-based fields, with the title and description also per locale;
- the `depends: active:1` conditions and the validation rules.

Rows that were already saved keep their meaning.

**Labels.** Shared labels such as status, title and sort order come from the core's translations. The PayPal-specific labels (the section names, the business account, the client id and secret hints) also come from the core's translations as long as the core carries them. Otherwise they fall back to the plugin's own translations in the application's locale (23 locales).

**What the plugin reads from the form.** Saved settings are read for anything the environment leaves empty, unless `PAYPAL_USE_STORED_SETTINGS=false`. That covers the account, the client id and secret, the title, the description, the sort order, the image, sandbox and the accepted currencies.

- A row for the channel and locale wins over a channel row, a locale row and a global row.
- A method switched off in the form (`active = 0`) stays off.
- Switching a method on in the form never enables it on its own: the environment switch is the explicit opt-in.
- Settings from the environment are never copied into the form.
- The client secret is kept server side. Like any `password` field of the core's configuration form, a secret saved in the form is sent back to administrators who open the form. To keep it out of the admin panel entirely, set it in the environment.

## Routes

| Route | Purpose |
|---|---|
| `GET /paypal/standard/pay/{reference}` | The form that posts to PayPal. It submits itself unless the shopper just cancelled. |
| `GET /paypal/standard/return/{reference}` | The return from PayPal: a waiting page that refreshes until the IPN arrives. |
| `GET /paypal/standard/return/{reference}/continue` | Goes on to the order confirmation without waiting. |
| `GET /paypal/standard/cancel/{reference}` | The cancel return. The order stays awaiting payment and the form is offered again. |
| `POST /paypal/standard/notify` | The IPN listener (outside CSRF). Answers `500` only when PayPal should retry, for example when the postback cannot reach PayPal. |
| `POST /paypal/standard/ipn` | Only with `PAYPAL_STANDARD_LEGACY_IPN_ROUTE=true`: the address the core's built-in PayPal Standard gave PayPal. |
| `GET /paypal/smart-button/pay/{reference}` | The payment page with PayPal's buttons. |
| `POST /paypal/smart-button/pay/{reference}/orders` | Creates (or returns) the PayPal order for the payment. |
| `POST /paypal/smart-button/pay/{reference}/capture` | `{"order_id": "..."}`: captures the approved PayPal order and settles the payment. |
| `GET /paypal/smart-button/config` | Whether the visitor's cart may pay with the Smart Button, and the SDK URL (public client id only). |

The references are random (`PP` followed by 32 hexadecimal characters), so a payment page cannot be guessed. The paths don't collide with the routes of the core's built-in PayPal.

## The Smart Button in your checkout

Checkout works without any change to your theme. After the order is placed, checkout redirects to the plugin's payment page, which shows the buttons.

To show the buttons inside your own checkout instead, add this element and script. It works in any template, with or without Vue (`v-pre` keeps Vue away from PayPal's frames):

```html
<div v-pre data-paypal-smart-button
     data-config-url="/paypal/smart-button/config"
     data-place-order-url="/api/checkout/onepage/orders"></div>
<script src="/vendor/paypal/smart-button.js" defer></script>
```

When the shopper clicks the button, the script calls the core's place-order endpoint. The core places the order once and answers with the plugin's payment URL. The script then creates and captures the PayPal order for that payment. The browser never sends an amount.

Instead of `data-place-order-url`, you can give a function that places the order through your checkout's own code and resolves to the redirect URL:

```js
RustyRegisterPaypal.mount(element, { configUrl: '/paypal/smart-button/config', placeOrder: () => myCheckout.placeOrder() });
```

If the shopper cancels or something fails after the order was placed, the script sends them to the payment page, where they can pay again. From a minijinja template you can also include the plugin's partial: `{% include "paypal::smart-button-embed" %}`. It reads `pay_url` or `place_order_url`, plus `sdk_url` or `config_url`.

## Core compatibility

The plugin uses only the core's public API:

- `payment::gateways` (`Gateway`, `Listing`, `register`, `find`);
- the order, cart and configuration models;
- `sales::invoices`;
- the `shop` middleware;
- the route and translator helpers.

It works with orders and payments made before the plugin:

- Orders keep `paypal_standard` and `paypal_smart_button` as their payment method.
- Saved settings under `sales.payment_methods.paypal_*` are read as described above.
- With `PAYPAL_STANDARD_LEGACY_IPN_ROUTE=true`, an IPN that PayPal sends for a payment the core's built-in Standard started is matched to its order through the cart id in `invoice`, and then verified like any other IPN.

The core's own PayPal must be removed before the plugin is installed. Until then, the core lists its own `paypal_standard` and `paypal_smart_button` next to the plugin's, its routes occupy `/paypal/standard/ipn`, and its checkout validation rejects `paypal_smart_button`.

## Development

The tests use a PostgreSQL database and fake PayPal at the HTTP client, so no request leaves the machine:

```bash
export TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/paypal_testing
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

`tools/install-check.sh` installs the plugin into a fresh storefront (`host/`) outside the repository. It migrates and seeds an empty database, then runs the host's tests:

- the plugin stays out of checkout until enabled;
- a product is bought with each method.

```bash
DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/paypal_host tools/install-check.sh
```

## License

MIT. See [LICENSE](LICENSE). Parts are derived from Bagisto (MIT, © Webkul Software). See [NOTICE.md](NOTICE.md) and [LICENSE-BAGISTO.md](LICENSE-BAGISTO.md). PayPal is a trademark of PayPal, Inc. This plugin is not affiliated with or endorsed by PayPal.
