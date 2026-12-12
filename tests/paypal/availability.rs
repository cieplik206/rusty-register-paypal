//! When checkout offers PayPal: off until enabled, each method on its own, never without an
//! account, never in a currency PayPal or the shop does not take, never against an admin who
//! switched it off, and with the methods registered under the core's codes. The core ships no
//! payment method, so what checkout lists is exactly what PayPal offers, unless a test installs
//! its own method next to it.

use laravel::testing::prelude::*;
use rusty_register::models::sales::{Order, OrderPayment};
use rusty_register::payment::gateways;
use rusty_register_paypal::models::PaypalPayment;

use crate::local_method::{LOCAL, LOCAL_TITLE};
use crate::mock::{self, BUSINESS};
use crate::support::{
    FOREIGN, SMART_BUTTON, STANDARD, Shopper, assert_nothing_to_pay_with, enabled, enabled_with_local_method,
    installed, installed_with_local_method, order_of, order_with, pln_only, product, save_setting, sell_in,
    smart_button_only, standard_only, stored_settings, unconfigured,
};

async fn listed<'a>(app: &'a Application, currency: &str) -> laravel::Result<(Shopper<'a>, Vec<String>)> {
    sell_in(currency).await?;
    let product = product(app, "25.00").await?;
    let shopper = Shopper::new(app);
    let listed = shopper.prepare(&product).await?;

    Ok((shopper, listed))
}

/// Checkout lists exactly `expected`; a PayPal method it does not list and a method of a package
/// the shop does not have are refused; with nothing listed, no order is placed.
async fn offers(app: &Application, currency: &str, expected: &[&str]) -> laravel::Result<()> {
    let (shopper, listed) = listed(app, currency).await?;

    let mut sorted = listed.clone();
    sorted.sort();
    let mut wanted: Vec<String> = expected.iter().map(|code| (*code).to_owned()).collect();
    wanted.sort();
    assert_eq!(sorted, wanted, "checkout lists exactly these");

    let mut refused: Vec<&str> = [STANDARD, SMART_BUTTON]
        .into_iter()
        .filter(|code| !expected.contains(code))
        .collect();
    refused.extend(FOREIGN);

    if expected.is_empty() {
        assert_nothing_to_pay_with(&shopper, &refused).await?;
    } else {
        for code in refused {
            shopper.choose(code).await.assert_status(403);
        }
    }

    Ok(())
}

#[laravel::test(app = installed)]
async fn reports_can_name_payments_without_a_stored_title(_app: Application) -> laravel::Result<()> {
    let core = rusty_register::support::core::load().await?;
    assert_eq!(
        rusty_register::payment::display_title(&core, "paypal_standard", None),
        "PayPal Standard"
    );
    assert!(!rusty_register::payment::is_offline("paypal_standard"));
    assert_eq!(
        rusty_register::payment::display_title(&core, "paypal_smart_button", None),
        "PayPal Smart Button"
    );
    assert!(!rusty_register::payment::is_offline("paypal_smart_button"));
    Ok(())
}

#[laravel::test(app = installed)]
async fn an_installed_plugin_offers_nothing_until_enabled(app: Application) -> laravel::Result<()> {
    offers(&app, "EUR", &[]).await
}

#[laravel::test(app = unconfigured)]
async fn an_enabled_plugin_without_an_account_offers_nothing(app: Application) -> laravel::Result<()> {
    offers(&app, "EUR", &[]).await
}

#[laravel::test(app = enabled)]
async fn both_methods_are_offered_when_enabled(app: Application) -> laravel::Result<()> {
    offers(&app, "EUR", &[STANDARD, SMART_BUTTON]).await
}

#[laravel::test(app = standard_only)]
async fn standard_is_enabled_on_its_own(app: Application) -> laravel::Result<()> {
    offers(&app, "EUR", &[STANDARD]).await
}

#[laravel::test(app = smart_button_only)]
async fn the_smart_button_is_enabled_on_its_own(app: Application) -> laravel::Result<()> {
    offers(&app, "EUR", &[SMART_BUTTON]).await
}

#[laravel::test(app = enabled)]
async fn a_currency_paypal_does_not_take_is_not_converted_but_not_offered(app: Application) -> laravel::Result<()> {
    offers(&app, "INR", &[]).await
}

#[laravel::test(app = enabled)]
async fn the_order_is_paid_in_its_own_currency(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    sell_in("PLN").await?;
    let product = product(&app, "49.99").await?;
    let (_, _, order, payment) = order_with(&app, &product, STANDARD).await?;

    assert_eq!(order.order_currency_code.as_deref(), Some("PLN"));
    assert_eq!(payment.currency, "PLN", "never swapped for USD");
    let total = order.grand_total.expect("the order has a total");
    let exponent = rusty_register_paypal::money::exponent("PLN").unwrap();
    assert_eq!(
        Some(payment.amount),
        rusty_register_paypal::money::exact_minor_units(&total, exponent)
    );
    assert!(
        payment.amount > 4_999,
        "the product and its shipping: {}",
        payment.amount
    );

    Ok(())
}

#[laravel::test(app = pln_only)]
async fn only_the_currencies_the_shop_accepts_are_offered(app: Application) -> laravel::Result<()> {
    offers(&app, "EUR", &[]).await?;
    offers(&app, "PLN", &[STANDARD, SMART_BUTTON]).await
}

#[laravel::test(app = enabled)]
async fn an_admin_who_switched_a_method_off_is_obeyed(app: Application) -> laravel::Result<()> {
    save_setting("sales.payment_methods.paypal_standard.active", "0").await?;
    offers(&app, "EUR", &[SMART_BUTTON]).await
}

#[laravel::test(app = installed)]
async fn a_saved_switch_alone_does_not_enable_the_plugin(app: Application) -> laravel::Result<()> {
    save_setting("sales.payment_methods.paypal_standard.active", "1").await?;
    save_setting("sales.payment_methods.paypal_smart_button.active", "1").await?;
    offers(&app, "EUR", &[]).await
}

#[laravel::test(app = stored_settings)]
async fn the_account_saved_in_the_admin_is_used(app: Application) -> laravel::Result<()> {
    offers(&app, "EUR", &[]).await?;

    save_setting("sales.payment_methods.paypal_standard.business_account", BUSINESS).await?;
    save_setting("sales.payment_methods.paypal_smart_button.client_id", mock::CLIENT_ID).await?;
    save_setting(
        "sales.payment_methods.paypal_smart_button.client_secret",
        mock::CLIENT_SECRET,
    )
    .await?;
    offers(&app, "EUR", &[STANDARD, SMART_BUTTON]).await?;

    let product = product(&app, "10.00").await?;
    let (_, _, _, payment) = order_with(&app, &product, STANDARD).await?;
    assert_eq!(payment.receiver.as_deref(), Some(BUSINESS));

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_plugin_registers_both_methods_under_the_cores_codes(_app: Application) -> laravel::Result<()> {
    let codes: Vec<String> = gateways::all()
        .iter()
        .map(|gateway| gateway.code().to_owned())
        .filter(|code| code.starts_with("paypal"))
        .collect();
    assert_eq!(codes.len(), 2, "{codes:?}");
    assert!(codes.contains(&STANDARD.to_owned()));
    assert!(codes.contains(&SMART_BUTTON.to_owned()));

    let gateway = gateways::find(STANDARD).unwrap();
    let listing = gateway.listing().await?;
    assert_eq!(listing.title, "PayPal Standard");
    assert!(listing.image.contains("paypal"), "{}", listing.image);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_order_placed_twice_keeps_one_payment(app: Application) -> laravel::Result<()> {
    sell_in("EUR").await?;
    let product = product(&app, "10.00").await?;
    let shopper = Shopper::new(&app);
    shopper.prepare(&product).await?;
    shopper.choose(STANDARD).await.assert_ok();
    let page = shopper.place_order().await?;
    let (order, payment) = order_of(&page).await?;

    let gateway = gateways::find(STANDARD).unwrap();
    let again = gateway.checkout_redirect(&order).await?;
    assert_eq!(again, page.split('?').next().unwrap_or_default());
    let (_, same) = order_of(&again).await?;
    assert_eq!(same.id, payment.id);

    let smart = gateways::find(SMART_BUTTON).unwrap();
    assert!(
        smart.checkout_redirect(&order).await.is_err(),
        "an order keeps the PayPal method it was placed with"
    );

    Ok(())
}

#[laravel::test(app = installed_with_local_method)]
async fn a_disabled_plugin_leaves_the_shops_other_method_alone(app: Application) -> laravel::Result<()> {
    offers(&app, "EUR", &[LOCAL]).await
}

#[laravel::test(app = enabled_with_local_method)]
async fn paypal_is_offered_next_to_the_shops_other_method(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    offers(&app, "EUR", &[STANDARD, SMART_BUTTON, LOCAL]).await?;

    // An order of the other method is no business of the plugin's.
    sell_in("EUR").await?;
    let product = product(&app, "12.00").await?;
    let shopper = Shopper::new(&app);
    shopper.prepare(&product).await?;
    shopper.choose(LOCAL).await.assert_ok();
    let next = shopper.place_order().await?;
    assert!(next.contains("/checkout/onepage/success"), "{next}");

    let order = Order::query()
        .order_by(Order::id.desc())
        .first()
        .await?
        .expect("the order is placed");
    let payment = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .expect("the order's payment");
    assert_eq!(payment.method, LOCAL);
    assert_eq!(payment.method_title.as_deref(), Some(LOCAL_TITLE));
    assert!(
        PaypalPayment::query().get().await?.is_empty(),
        "no PayPal payment for another method's order"
    );

    // PayPal still pays its own orders in the same shop.
    let (_, _, paid_with, _) = order_with(&app, &product, STANDARD).await?;
    assert_ne!(paid_with.id, order.id);

    Ok(())
}
