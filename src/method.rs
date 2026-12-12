//! The two checkout methods, `paypal_standard` and `paypal_smart_button`, registered with the
//! core's payment gateway registry. Each is switched on by itself.

use std::sync::Arc;

use laravel::container::Registrar;
use rusty_register::checkout::cart::Cart;
use rusty_register::models::sales::Order;
use rusty_register::payment::gateways::{self, Gateway, GatewayFuture, Listing};

use crate::config::Settings;
use crate::{lang, money, payments};

/// A PayPal checkout method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// A redirect to PayPal's web checkout, settled by PayPal's IPN.
    Standard,
    /// PayPal's JavaScript buttons, settled by capturing the PayPal order (Orders v2).
    SmartButton,
}

impl Method {
    pub const ALL: [Self; 2] = [Self::Standard, Self::SmartButton];

    pub fn code(self) -> &'static str {
        match self {
            Self::Standard => "paypal_standard",
            Self::SmartButton => "paypal_smart_button",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|method| method.code() == code)
    }
}

/// Registers both methods with checkout.
pub fn register(app: &Registrar) {
    for method in Method::ALL {
        gateways::register(app, Arc::new(PaypalGateway(method)));
    }
}

/// A [`Method`] as the core's checkout sees it.
pub struct PaypalGateway(pub Method);

impl Gateway for PaypalGateway {
    fn code(&self) -> &str {
        self.0.code()
    }

    fn is_available<'a>(&'a self, cart: &'a Cart) -> GatewayFuture<'a, bool> {
        Box::pin(async move {
            let settings = Settings::of(self.0, None, None).await?;

            if !settings.enabled || !settings.is_configured() {
                return Ok(false);
            }

            let Some(model) = cart.get_cart().await? else {
                return Ok(false);
            };

            Ok(model
                .cart_currency_code
                .as_deref()
                .zip(model.grand_total.as_ref())
                .is_some_and(|(currency, total)| payable(&settings, currency, total).is_some()))
        })
    }

    fn listing(&self) -> GatewayFuture<'_, Listing> {
        Box::pin(async move {
            let settings = Settings::of(self.0, None, None).await?;
            let code = self.0.code();

            let image = match &settings.image {
                Some(path) => laravel::storage::url(path).await?,
                None => laravel::url::vendor_asset("paypal", "images/paypal.png"),
            };

            Ok(Listing {
                title: settings
                    .title
                    .clone()
                    .unwrap_or_else(|| lang::get(&format!("{code}.title"))),
                description: settings
                    .description
                    .clone()
                    .unwrap_or_else(|| lang::get(&format!("{code}.description"))),
                image,
                sort: settings.sort,
            })
        })
    }

    /// The order's payment page. Opened in the transaction that placed the order; PayPal is not
    /// called here.
    fn checkout_redirect<'a>(&'a self, order: &'a Order) -> GatewayFuture<'a, String> {
        Box::pin(async move { payments::open(self.0, order).await })
    }
}

/// The amount in minor units when the method can take it in the currency: PayPal supports the
/// currency, the shop accepts it, and the amount is positive and has no more decimals than PayPal
/// takes in it.
pub fn payable(settings: &Settings, currency: &str, total: &laravel::numeric::Decimal) -> Option<i64> {
    let exponent = money::exponent(currency)?;

    if !settings.accepts(currency) {
        return None;
    }

    money::exact_minor_units(total, exponent).filter(|amount| *amount >= 1)
}
