//! The `PAYPAL_*` settings, and the settings of one method in one channel.
//!
//! Both methods stay out of checkout until their own switch (`PAYPAL_STANDARD_ENABLED`,
//! `PAYPAL_SMART_BUTTON_ENABLED`) is on. A shop that configured PayPal in the admin panel of the
//! core before the plugin existed keeps those settings: each value the environment leaves unset is
//! read from the stored `sales.payment_methods.{code}.*` configuration of the channel, so the
//! business account, the REST app and the titles carry over without copying secrets into `.env`.
//! A stored `active` of `0` switches the method off in that channel; a stored `1` never switches it
//! on by itself.

use laravel::config::Section;
use laravel::time::ExactDuration;
use rusty_register::models::core::CoreConfig;

use crate::method::Method;

/// What the environment says about PayPal.
#[derive(Clone, Debug, Section)]
pub struct PaypalConfig {
    /// Offer PayPal Standard (a redirect to PayPal, settled by IPN) at checkout.
    #[env("PAYPAL_STANDARD_ENABLED", default = false)]
    pub standard_enabled: bool,
    /// Offer the PayPal Smart Button (PayPal's JavaScript buttons and the Orders v2 API).
    #[env("PAYPAL_SMART_BUTTON_ENABLED", default = false)]
    pub smart_button_enabled: bool,
    /// Talk to PayPal's sandbox. Unset: the stored setting, else the sandbox.
    #[env("PAYPAL_SANDBOX")]
    pub sandbox: Option<bool>,
    /// The PayPal account (e-mail address) PayPal Standard payments are made to.
    #[env("PAYPAL_STANDARD_BUSINESS_ACCOUNT")]
    pub business_account: Option<String>,
    /// The PayPal merchant id of that account. When set, an IPN must name it as `receiver_id`.
    #[env("PAYPAL_STANDARD_RECEIVER_ID")]
    pub receiver_id: Option<String>,
    /// The REST app of the Smart Button.
    #[env("PAYPAL_CLIENT_ID")]
    pub client_id: Option<String>,
    #[env("PAYPAL_CLIENT_SECRET")]
    pub client_secret: Option<String>,
    /// The PayPal merchant id the Smart Button's payments must go to. When set, it is sent as the
    /// payee and every PayPal order must name it.
    #[env("PAYPAL_MERCHANT_ID")]
    pub merchant_id: Option<String>,
    /// The currencies the shop takes PayPal payments in, comma separated (`EUR,PLN`). Unset: every
    /// currency PayPal supports. A cart in any other currency is not offered PayPal: its currency
    /// is never replaced by another one.
    #[env("PAYPAL_ACCEPTED_CURRENCIES")]
    pub accepted_currencies: Option<String>,
    #[env("PAYPAL_STANDARD_TITLE")]
    pub standard_title: Option<String>,
    #[env("PAYPAL_STANDARD_DESCRIPTION")]
    pub standard_description: Option<String>,
    #[env("PAYPAL_STANDARD_SORT")]
    pub standard_sort: Option<i64>,
    #[env("PAYPAL_SMART_BUTTON_TITLE")]
    pub smart_button_title: Option<String>,
    #[env("PAYPAL_SMART_BUTTON_DESCRIPTION")]
    pub smart_button_description: Option<String>,
    #[env("PAYPAL_SMART_BUTTON_SORT")]
    pub smart_button_sort: Option<i64>,
    /// A PayPal partner attribution id (BN code) of your own, sent with the Smart Button's calls.
    #[env("PAYPAL_PARTNER_ATTRIBUTION_ID")]
    pub partner_attribution_id: Option<String>,
    /// Read what the environment leaves unset from the core's stored payment method settings.
    #[env("PAYPAL_USE_STORED_SETTINGS", default = true)]
    pub use_stored_settings: bool,
    /// Also answer IPNs at `/paypal/standard/ipn`, the address the core's built-in PayPal Standard
    /// gave PayPal. Turn on only once the core no longer registers that route itself.
    #[env("PAYPAL_STANDARD_LEGACY_IPN_ROUTE", default = false)]
    pub legacy_ipn_route: bool,
    /// The REST API base URL, when it is neither PayPal's live nor sandbox API (a local double).
    #[env("PAYPAL_API_URL")]
    pub api_url: Option<String>,
    /// How long a call to PayPal may take.
    #[env("PAYPAL_TIMEOUT", seconds, default = 20)]
    pub timeout: ExactDuration,
}

impl PaypalConfig {
    /// The current application's settings.
    pub fn current() -> Self {
        laravel::config().section::<Self>().clone()
    }

    pub fn enabled(&self, method: Method) -> bool {
        match method {
            Method::Standard => self.standard_enabled,
            Method::SmartButton => self.smart_button_enabled,
        }
    }
}

/// The settings of one method in one channel: the environment first, then the stored settings.
#[derive(Clone)]
pub struct Settings {
    pub method: Method,
    /// The method's switch is on and the channel did not switch it off.
    pub enabled: bool,
    pub sandbox: bool,
    pub title: Option<String>,
    pub description: Option<String>,
    /// A stored logo (a storage path), else the plugin's own.
    pub image: Option<String>,
    pub sort: i64,
    pub business_account: Option<String>,
    pub receiver_id: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub merchant_id: Option<String>,
    /// Upper case; empty for every currency PayPal supports.
    pub accepted_currencies: Vec<String>,
    pub partner_attribution_id: Option<String>,
    pub api_url: Option<String>,
    pub timeout: ExactDuration,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Settings")
            .field("method", &self.method)
            .field("enabled", &self.enabled)
            .field("sandbox", &self.sandbox)
            .field("business_account", &self.business_account)
            .field("client_id", &self.client_id)
            .field("merchant_id", &self.merchant_id)
            .field("accepted_currencies", &self.accepted_currencies)
            .finish_non_exhaustive()
    }
}

impl Settings {
    /// The method's settings in `channel` (the storefront's current channel when `None`), titles
    /// in `locale` (the current locale when `None`).
    pub async fn of(method: Method, channel: Option<&str>, locale: Option<&str>) -> laravel::Result<Self> {
        let config = PaypalConfig::current();
        let stored = if config.use_stored_settings {
            Stored::load(method, channel, locale).await?
        } else {
            Stored::default()
        };

        Ok(Self::resolve(method, &config, &stored))
    }

    /// The settings from the environment and what is stored, the environment first.
    pub fn resolve(method: Method, config: &PaypalConfig, stored: &Stored) -> Self {
        let pick = |env: &Option<String>, field: &str| filled(env).or_else(|| stored.get(field));
        let (title, description, sort) = match method {
            Method::Standard => (
                &config.standard_title,
                &config.standard_description,
                config.standard_sort,
            ),
            Method::SmartButton => (
                &config.smart_button_title,
                &config.smart_button_description,
                config.smart_button_sort,
            ),
        };

        let switched_off = stored.get("active").is_some_and(|active| !truthy(&active));

        Self {
            method,
            enabled: config.enabled(method) && !switched_off,
            sandbox: config
                .sandbox
                .or_else(|| stored.get("sandbox").map(|value| truthy(&value)))
                .unwrap_or(true),
            title: pick(title, "title"),
            description: pick(description, "description"),
            image: stored.get("image"),
            sort: sort
                .or_else(|| stored.get("sort").and_then(|sort| sort.trim().parse().ok()))
                .unwrap_or(match method {
                    Method::SmartButton => 5,
                    Method::Standard => 6,
                }),
            business_account: match method {
                Method::Standard => pick(&config.business_account, "business_account"),
                Method::SmartButton => None,
            },
            receiver_id: filled(&config.receiver_id),
            client_id: match method {
                Method::SmartButton => pick(&config.client_id, "client_id"),
                Method::Standard => None,
            },
            client_secret: match method {
                Method::SmartButton => pick(&config.client_secret, "client_secret"),
                Method::Standard => None,
            },
            merchant_id: filled(&config.merchant_id),
            accepted_currencies: pick(&config.accepted_currencies, "accepted_currencies")
                .map(|list| {
                    list.split(',')
                        .map(|code| code.trim().to_ascii_uppercase())
                        .filter(|code| !code.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            partner_attribution_id: filled(&config.partner_attribution_id),
            api_url: filled(&config.api_url),
            timeout: config.timeout,
        }
    }

    /// Everything the method needs to take a payment is set.
    pub fn is_configured(&self) -> bool {
        match self.method {
            Method::Standard => self.business_account.is_some(),
            Method::SmartButton => self.client_id.is_some() && self.client_secret.is_some(),
        }
    }

    /// The shop takes payments in the currency with this method.
    pub fn accepts(&self, currency: &str) -> bool {
        self.accepted_currencies.is_empty() || self.accepted_currencies.iter().any(|code| code == currency)
    }

    /// PayPal's REST API.
    pub fn api_base(&self) -> String {
        match &self.api_url {
            Some(url) => url.trim_end_matches('/').to_owned(),
            None if self.sandbox => "https://api-m.sandbox.paypal.com".to_owned(),
            None => "https://api-m.paypal.com".to_owned(),
        }
    }
}

/// PayPal's web checkout that PayPal Standard's form posts to.
pub fn standard_url(sandbox: bool) -> &'static str {
    if sandbox {
        "https://www.sandbox.paypal.com/cgi-bin/webscr"
    } else {
        "https://www.paypal.com/cgi-bin/webscr"
    }
}

/// Where an IPN is posted back to be verified, in the environment the payment was made in.
pub fn ipn_verify_url(sandbox: bool) -> &'static str {
    if sandbox {
        "https://ipnpb.sandbox.paypal.com/cgi-bin/webscr"
    } else {
        "https://ipnpb.paypal.com/cgi-bin/webscr"
    }
}

/// The core's stored settings of one method in one channel and locale.
#[derive(Clone, Debug, Default)]
pub struct Stored {
    values: Vec<(String, String)>,
}

impl Stored {
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Self {
            values: pairs
                .iter()
                .map(|(field, value)| ((*field).to_owned(), (*value).to_owned()))
                .collect(),
        }
    }

    /// The rows of `sales.payment_methods.{code}.*`, the one of the channel and locale preferred
    /// to the one of the channel alone, then to one without a channel.
    async fn load(method: Method, channel: Option<&str>, locale: Option<&str>) -> laravel::Result<Self> {
        let prefix = format!("sales.payment_methods.{}.", method.code());
        let channel = match channel {
            Some(channel) => channel.to_owned(),
            None => current_channel(),
        };
        let locale = match locale {
            Some(locale) => locale.to_owned(),
            None => rusty_register::support::translator::locale(),
        };

        let rows = CoreConfig::query()
            .filter(CoreConfig::code.starts_with(prefix.as_str()))
            .get()
            .await?;

        let mut values: Vec<(String, (u8, String))> = Vec::new();

        for row in rows {
            let Some(field) = row.code.strip_prefix(&prefix) else {
                continue;
            };
            let rank = match (row.channel_code.as_deref(), row.locale_code.as_deref()) {
                (Some(c), Some(l)) if c == channel && l == locale => 4,
                (Some(c), None) if c == channel => 3,
                (None, Some(l)) if l == locale => 2,
                (None, None) => 1,
                _ => continue,
            };

            match values.iter_mut().find(|(known, _)| known == field) {
                Some((_, best)) if best.0 >= rank => {}
                Some((_, best)) => *best = (rank, row.value),
                None => values.push((field.to_owned(), (rank, row.value))),
            }
        }

        Ok(Self {
            values: values.into_iter().map(|(field, (_, value))| (field, value)).collect(),
        })
    }

    /// The stored value of the field, when it is not empty.
    pub fn get(&self, field: &str) -> Option<String> {
        self.values
            .iter()
            .find(|(known, _)| known == field)
            .map(|(_, value)| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }
}

/// The storefront's current channel, else the application's default channel.
pub fn current_channel() -> String {
    rusty_register::support::core::try_current()
        .and_then(|core| core.requested_channel_code())
        .unwrap_or_else(rusty_register::support::core::config::app_channel)
}

fn filled(value: &Option<String>) -> Option<String> {
    value
        .as_ref()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// PHP's truthiness of a stored value.
fn truthy(value: &str) -> bool {
    !matches!(value.trim(), "" | "0" | "false")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> PaypalConfig {
        PaypalConfig {
            standard_enabled: true,
            smart_button_enabled: true,
            sandbox: None,
            business_account: None,
            receiver_id: None,
            client_id: None,
            client_secret: None,
            merchant_id: None,
            accepted_currencies: None,
            standard_title: None,
            standard_description: None,
            standard_sort: None,
            smart_button_title: None,
            smart_button_description: None,
            smart_button_sort: None,
            partner_attribution_id: None,
            use_stored_settings: true,
            legacy_ipn_route: false,
            api_url: None,
            timeout: std::time::Duration::from_secs(20).into(),
        }
    }

    #[test]
    fn the_environment_wins_over_what_is_stored() {
        let mut config = config();
        config.business_account = Some("env@example.test".into());
        let stored = Stored::from_pairs(&[("business_account", "stored@example.test"), ("title", "Stored")]);

        let settings = Settings::resolve(Method::Standard, &config, &stored);

        assert_eq!(settings.business_account.as_deref(), Some("env@example.test"));
        assert_eq!(settings.title.as_deref(), Some("Stored"));
        assert!(settings.sandbox, "the sandbox unless told otherwise");
    }

    #[test]
    fn a_stored_switch_turns_a_method_off_but_never_on() {
        let mut config = config();
        let off = Stored::from_pairs(&[("active", "0")]);
        let on = Stored::from_pairs(&[("active", "1")]);

        assert!(!Settings::resolve(Method::Standard, &config, &off).enabled);
        assert!(Settings::resolve(Method::Standard, &config, &on).enabled);

        config.standard_enabled = false;
        assert!(!Settings::resolve(Method::Standard, &config, &on).enabled);
        assert!(Settings::resolve(Method::SmartButton, &config, &on).enabled);
    }

    #[test]
    fn needs_the_account_or_the_rest_app() {
        let config = config();
        let empty = Stored::default();
        assert!(!Settings::resolve(Method::Standard, &config, &empty).is_configured());
        assert!(!Settings::resolve(Method::SmartButton, &config, &empty).is_configured());

        let stored = Stored::from_pairs(&[("client_id", "id"), ("client_secret", "secret")]);
        assert!(Settings::resolve(Method::SmartButton, &config, &stored).is_configured());
        assert!(!Settings::resolve(Method::Standard, &config, &stored).is_configured());
    }

    #[test]
    fn accepts_the_listed_currencies_only() {
        let mut config = config();
        config.accepted_currencies = Some(" eur, PLN ,".into());
        let settings = Settings::resolve(Method::SmartButton, &config, &Stored::default());

        assert!(settings.accepts("EUR"));
        assert!(settings.accepts("PLN"));
        assert!(!settings.accepts("USD"));
    }
}
