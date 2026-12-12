//! The admin's settings form of both methods (Configure > Sales > Payment Methods), as the core's
//! built-in PayPal declared it in `config('core')`: the same sections, codes, field types,
//! channel and locale scopes, `depends` conditions and validation, so the rows already saved
//! under `sales.payment_methods.paypal_*` keep their meaning. [`install`] adds the sections the
//! core no longer declares to `config('core')`, after every other section, and leaves any section
//! the core still declares as it is.
//!
//! What the form saves is read by [`crate::config::Settings`], where the environment comes first
//! and a method switched on in the form alone stays off.

use rusty_register::support::core::config;
use rusty_register::support::translator;
use serde_json::{Value, json};

/// The core's labels of the payment methods' settings.
const CORE_LABELS: &str = "admin::app.configuration.index.sales.payment-methods.";

/// The two sections, keyed `sales.payment_methods.paypal_smart_button` and
/// `sales.payment_methods.paypal_standard`, their labels as [`label`] resolves them.
pub fn sections() -> Vec<Value> {
    let core = |name: &str| format!("{CORE_LABELS}{name}");
    let status = || {
        json!({
            "name": "active",
            "title": core("status"),
            "type": "boolean",
            "channel_based": true,
            "locale_based": false,
        })
    };
    let title = || {
        json!({
            "name": "title",
            "title": core("title"),
            "type": "text",
            "depends": "active:1",
            "validation": "required_if:active,1",
            "channel_based": true,
            "locale_based": true,
        })
    };
    let description = || {
        json!({
            "name": "description",
            "title": core("description"),
            "type": "textarea",
            "depends": "active:1",
            "channel_based": true,
            "locale_based": true,
        })
    };
    let image = || {
        json!({
            "name": "image",
            "title": core("logo"),
            "type": "image",
            "info": core("logo-information"),
            "depends": "active:1",
            "channel_based": true,
            "locale_based": false,
            "validation": "mimes:bmp,jpeg,jpg,png,webp",
        })
    };
    let sandbox = || {
        json!({
            "name": "sandbox",
            "title": core("sandbox"),
            "type": "boolean",
            "depends": "active:1",
            "channel_based": true,
            "locale_based": false,
        })
    };
    let sort = || {
        json!({
            "name": "sort",
            "title": core("sort-order"),
            "type": "number",
            "depends": "active:1",
            "validation": "required_if:active,1|integer|min:1",
            "channel_based": true,
            "locale_based": false,
        })
    };

    vec![
        json!({
            "key": "sales.payment_methods.paypal_smart_button",
            "name": label("paypal-smart-button", "admin.smart-button-section"),
            "info": label("paypal-smart-button-info", "admin.smart-button-section-info"),
            "sort": 5,
            "fields": [
                status(),
                title(),
                description(),
                image(),
                {
                    "name": "client_id",
                    "title": core("client-id"),
                    "info": label("client-id-info", "admin.client-id-info"),
                    "type": "text",
                    "depends": "active:1",
                    "channel_based": true,
                    "locale_based": false,
                },
                {
                    "name": "client_secret",
                    "title": core("client-secret"),
                    "info": label("client-secret-info", "admin.client-secret-info"),
                    "type": "password",
                    "depends": "active:1",
                    "channel_based": true,
                    "locale_based": false,
                },
                {
                    "name": "accepted_currencies",
                    "title": core("accepted-currencies"),
                    "info": core("accepted-currencies-info"),
                    "type": "text",
                    "depends": "active:1",
                    "channel_based": true,
                    "locale_based": false,
                },
                sandbox(),
                sort(),
            ],
        }),
        json!({
            "key": "sales.payment_methods.paypal_standard",
            "name": label("paypal-standard", "admin.standard-section"),
            "info": label("paypal-standard-info", "admin.standard-section-info"),
            "sort": 6,
            "fields": [
                status(),
                title(),
                description(),
                image(),
                {
                    "name": "business_account",
                    "title": label("business-account", "admin.business-account"),
                    "type": "text",
                    "depends": "active:1",
                    "validation": "required_if:active,1",
                    "channel_based": true,
                    "locale_based": false,
                },
                sandbox(),
                sort(),
            ],
        }),
    ]
}

/// The core's label `name` while the core's translations carry it (the admin panel translates it
/// in every locale), else the plugin's own line in the application's locale.
pub fn label(name: &str, own: &str) -> String {
    let key = format!("{CORE_LABELS}{name}");

    if translator::has_in(&key, &translator::fallback_locale()) {
        key
    } else {
        crate::lang::get_in(&translator::default_locale(), own)
    }
}

/// `config('core')` with `sections` added after its items, each one whose key it does not hold
/// yet. Nothing it holds is replaced, reordered or repeated.
pub fn merged(core: Option<&Value>, sections: Vec<Value>) -> Value {
    let mut items = core.and_then(Value::as_array).cloned().unwrap_or_default();

    for section in sections {
        let declared = items.iter().any(|item| item["key"] == section["key"]);
        if !declared {
            items.push(section);
        }
    }

    Value::Array(items)
}

/// Adds the sections to the application's `config('core')`. Runs when the application boots.
pub fn install() {
    let core = merged(config::get("core"), sections());

    if Some(&core) != config::get("core") {
        config::set("core", core);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(core: &Value) -> Vec<String> {
        core.as_array()
            .unwrap()
            .iter()
            .map(|item| item["key"].as_str().unwrap().to_owned())
            .collect()
    }

    fn section(key: &str) -> Value {
        json!({ "key": key, "name": "core's", "fields": [] })
    }

    #[test]
    fn adds_the_sections_after_the_cores() {
        let core = json!([
            section("sales.payment_methods"),
            section("sales.payment_methods.cashondelivery")
        ]);
        let merged = merged(Some(&core), vec![section("sales.payment_methods.paypal_standard")]);

        assert_eq!(
            keys(&merged),
            [
                "sales.payment_methods",
                "sales.payment_methods.cashondelivery",
                "sales.payment_methods.paypal_standard"
            ]
        );
    }

    #[test]
    fn keeps_a_section_the_core_still_declares_and_adds_none_twice() {
        let core = json!([section("sales.payment_methods.paypal_standard")]);
        let ours = json!({ "key": "sales.payment_methods.paypal_standard", "name": "ours", "fields": [] });
        let merged = merged(Some(&core), vec![ours.clone(), ours]);

        assert_eq!(keys(&merged), ["sales.payment_methods.paypal_standard"]);
        assert_eq!(merged[0]["name"], "core's");
    }

    #[test]
    fn starts_a_list_when_the_core_declares_nothing() {
        let merged = merged(None, vec![section("a"), section("b"), section("a")]);

        assert_eq!(keys(&merged), ["a", "b"]);
    }
}
