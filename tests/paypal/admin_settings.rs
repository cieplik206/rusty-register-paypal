//! The admin's settings form of both methods, declared by the plugin now that the core's
//! `config('core')` no longer carries it: shown in Configure > Sales > Payment Methods, validated,
//! saved per channel and locale under the codes the core used, read back by the plugin with the
//! environment first, and never handing a secret from the environment to a page.

use laravel::Application;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rusty_register::http::auth;
use rusty_register::models::core::CoreConfig;
use rusty_register::models::user::Admin;
use rusty_register::support::core::{self, config};
use rusty_register::support::routes;
use rusty_register::support::translator;
use rusty_register_paypal::Method;
use rusty_register_paypal::admin_settings;
use rusty_register_paypal::config::Settings;
use serde_json::{Value, json};

use crate::mock::{self, BUSINESS};
use crate::support::{SMART_BUTTON, STANDARD, Shopper, enabled, product, sell_in, stored_settings, storefront};

const SECTIONS: [&str; 2] = [
    "sales.payment_methods.paypal_smart_button",
    "sales.payment_methods.paypal_standard",
];

async fn admin_session() -> laravel::Result<Value> {
    let admin = Admin::factory().create().await?;
    Ok(json!({ auth::admin::SESSION_KEY: admin.id }))
}

async fn save(app: &Application, locale: &str, channel: &str, methods: Value) -> laravel::Result<TestResponse> {
    let url = routes::url(
        "admin.configuration.store",
        vec!["sales".into(), "payment_methods".into()],
    )?;

    Ok(app
        .post(url)
        .with_session(admin_session().await?)
        .json(json!({
            "locale": locale,
            "channel": channel,
            "sales": { "payment_methods": methods },
        }))
        .await)
}

async fn rows(code: &str) -> laravel::Result<Vec<CoreConfig>> {
    CoreConfig::query().filter(CoreConfig::code.eq(code)).get().await
}

fn standard(title: &str) -> Value {
    json!({
        "active": 1,
        "title": title,
        "description": format!("{title} description"),
        "business_account": "saved-account@example.test",
        "sandbox": 1,
        "sort": 3,
    })
}

fn smart_button(title: &str) -> Value {
    json!({
        "active": 1,
        "title": title,
        "client_id": "saved-client-id",
        "client_secret": "saved-client-secret",
        "accepted_currencies": "EUR,PLN",
        "sandbox": 1,
        "sort": 2,
    })
}

#[laravel::test(app = enabled)]
async fn both_sections_are_declared_once_after_the_cores_own(_app: Application) -> laravel::Result<()> {
    let items = config::get("core").and_then(Value::as_array).expect("config('core')");
    let keys: Vec<&str> = items.iter().filter_map(|item| item["key"].as_str()).collect();

    for key in SECTIONS {
        assert_eq!(keys.iter().filter(|existing| **existing == key).count(), 1, "{key}");
    }
    for kept in ["sales.payment_methods", "sales.carriers", "general.general"] {
        assert!(keys.contains(&kept), "the core's {kept} stays");
    }
    // The plugin's sections come after the core's own payment section.
    let parent = keys.iter().position(|key| *key == "sales.payment_methods").unwrap();
    for key in SECTIONS {
        let at = keys.iter().position(|existing| *existing == key).unwrap();
        assert!(at > parent, "{key} after the core's payment section");
    }

    // Booting again (another provider calling `install`) repeats nothing.
    admin_settings::install();
    let again = config::get("core").and_then(Value::as_array).unwrap();
    assert_eq!(again.len(), items.len());

    // The fields keep the core's codes, scopes, conditions and rules.
    let field = |code: &str| config::field(code).cloned().unwrap_or(Value::Null);
    assert_eq!(
        field("sales.payment_methods.paypal_standard.active")["channel_based"],
        true
    );
    assert_eq!(
        field("sales.payment_methods.paypal_standard.title")["locale_based"],
        true
    );
    assert_eq!(
        field("sales.payment_methods.paypal_standard.business_account")["validation"],
        "required_if:active,1"
    );
    assert_eq!(
        field("sales.payment_methods.paypal_standard.business_account")["depends"],
        "active:1"
    );
    assert_eq!(
        field("sales.payment_methods.paypal_smart_button.client_secret")["type"],
        "password"
    );
    assert_eq!(
        field("sales.payment_methods.paypal_smart_button.sort")["validation"],
        "required_if:active,1|integer|min:1"
    );

    Ok(())
}

/// The PayPal labels of the core's admin translations, and the plugin's lines for them.
const OWN_LABELS: [(&str, &str); 7] = [
    ("paypal-smart-button", "admin.smart-button-section"),
    ("paypal-smart-button-info", "admin.smart-button-section-info"),
    ("paypal-standard", "admin.standard-section"),
    ("paypal-standard-info", "admin.standard-section-info"),
    ("business-account", "admin.business-account"),
    ("client-id-info", "admin.client-id-info"),
    ("client-secret-info", "admin.client-secret-info"),
];

const CORE_LABELS: &str = "admin::app.configuration.index.sales.payment-methods.";

#[laravel::test(app = enabled)]
async fn labels_the_core_no_longer_carries_come_from_the_plugin(_app: Application) -> laravel::Result<()> {
    for (name, own) in OWN_LABELS {
        let key = format!("{CORE_LABELS}{name}");
        let label = admin_settings::label(name, own);
        if translator::has_in(&key, "en") {
            assert_eq!(label, key, "the core translates its label in every locale of the panel");
        } else {
            assert_eq!(label, rusty_register_paypal::lang::get_in("en", own));
        }
    }
    assert_eq!(
        admin_settings::label("no-such-label", "admin.business-account"),
        "Business Account"
    );

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_admin_sees_both_forms_without_the_secret_from_the_environment(app: Application) -> laravel::Result<()> {
    let url = routes::url(
        "admin.configuration.index",
        vec!["sales".into(), "payment_methods".into()],
    )?;
    let response = app.get(url).with_session(admin_session().await?).await;
    response.assert_ok();
    let page = response.text();

    for code in [
        "sales.payment_methods.paypal_standard.business_account",
        "sales.payment_methods.paypal_smart_button.client_id",
        "sales.payment_methods.paypal_smart_button.client_secret",
    ] {
        assert!(page.contains(code), "the form shows {code}");
    }
    assert!(page.contains("PayPal Standard"), "the section's name is translated");
    assert!(
        !page.contains(mock::CLIENT_SECRET),
        "the environment's secret stays out of the page"
    );
    assert!(
        !page.contains(mock::CLIENT_ID),
        "the environment's settings are not copied into the form"
    );

    Ok(())
}

#[laravel::test(app = stored_settings)]
async fn settings_saved_per_channel_and_locale_are_read_back(app: Application) -> laravel::Result<()> {
    save(
        &app,
        "en",
        "default",
        json!({ "paypal_standard": standard("PayPal EN"), "paypal_smart_button": smart_button("Button EN") }),
    )
    .await
    .map(|response| saved(&response))?;
    save(
        &app,
        "pl",
        "default",
        json!({ "paypal_standard": standard("PayPal PL"), "paypal_smart_button": smart_button("Przycisk PL") }),
    )
    .await
    .map(|response| saved(&response))?;

    // Stored under the core's codes: channel based, the titles also per locale.
    let titles = rows("sales.payment_methods.paypal_standard.title").await?;
    assert_eq!(titles.len(), 2);
    assert!(titles.iter().all(|row| row.channel_code.as_deref() == Some("default")));
    let mut locales: Vec<_> = titles.iter().filter_map(|row| row.locale_code.clone()).collect();
    locales.sort();
    assert_eq!(locales, ["en", "pl"]);
    let accounts = rows("sales.payment_methods.paypal_standard.business_account").await?;
    assert_eq!(accounts.len(), 1, "one per channel, not per locale");
    assert_eq!(accounts[0].channel_code.as_deref(), Some("default"));
    assert_eq!(accounts[0].locale_code, None);

    // The core reads them in their scope...
    let core = core::load().await?;
    assert_eq!(
        core.config_data_in(
            "sales.payment_methods.paypal_standard.title",
            Some("default"),
            Some("pl")
        ),
        json!("PayPal PL")
    );

    // ...and so does the plugin.
    let pl = Settings::of(Method::Standard, Some("default"), Some("pl")).await?;
    assert_eq!(pl.title.as_deref(), Some("PayPal PL"));
    assert_eq!(pl.description.as_deref(), Some("PayPal PL description"));
    assert_eq!(pl.business_account.as_deref(), Some("saved-account@example.test"));
    assert_eq!(pl.sort, 3);
    assert!(pl.sandbox);
    let en = Settings::of(Method::Standard, Some("default"), Some("en")).await?;
    assert_eq!(en.title.as_deref(), Some("PayPal EN"));

    let button = Settings::of(Method::SmartButton, Some("default"), Some("pl")).await?;
    assert_eq!(button.client_id.as_deref(), Some("saved-client-id"));
    assert_eq!(button.client_secret.as_deref(), Some("saved-client-secret"));
    assert!(button.accepts("PLN") && !button.accepts("USD"));
    assert_eq!(button.sort, 2);

    // Another channel sees nothing of the default channel's settings.
    let other = Settings::of(Method::Standard, Some("other"), Some("pl")).await?;
    assert_eq!(other.business_account, None);
    assert_eq!(other.title, None);

    // Checkout lists the saved titles, and pages never show the saved secret.
    let (_paypal, _http) = mock::paypal();
    sell_in("EUR").await?;
    let product = product(&app, "10.00").await?;
    let shopper = Shopper::new(&app);
    let listed = shopper.prepare(&product).await?;
    assert!(
        listed.contains(&STANDARD.to_owned()) && listed.contains(&SMART_BUTTON.to_owned()),
        "{listed:?}"
    );
    let config = shopper.get("/paypal/smart-button/config").await;
    assert!(config.text().contains("saved-client-id"));
    assert!(!config.text().contains("saved-client-secret"));

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_environment_comes_before_saved_settings(app: Application) -> laravel::Result<()> {
    save(
        &app,
        "en",
        "default",
        json!({ "paypal_standard": standard("Saved title") }),
    )
    .await
    .map(|response| saved(&response))?;

    let settings = Settings::of(Method::Standard, Some("default"), Some("en")).await?;
    assert_eq!(
        settings.business_account.as_deref(),
        Some(BUSINESS),
        "the environment's account"
    );
    assert_eq!(
        settings.title.as_deref(),
        Some("Saved title"),
        "what the environment leaves empty"
    );

    Ok(())
}

fn titled_by_env() -> Application {
    storefront(&[("PAYPAL_STANDARD_TITLE", "Title from env")])
}

#[laravel::test(app = titled_by_env)]
async fn a_title_from_the_environment_wins(app: Application) -> laravel::Result<()> {
    save(
        &app,
        "en",
        "default",
        json!({ "paypal_standard": standard("Saved title") }),
    )
    .await
    .map(|response| saved(&response))?;

    let settings = Settings::of(Method::Standard, Some("default"), Some("en")).await?;
    assert_eq!(settings.title.as_deref(), Some("Title from env"));

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_method_switched_off_in_the_form_leaves_checkout(app: Application) -> laravel::Result<()> {
    let response = save(
        &app,
        "en",
        "default",
        json!({ "paypal_standard": { "active": 0 }, "paypal_smart_button": smart_button("Button") }),
    )
    .await?;
    saved(&response);
    assert_eq!(
        rows("sales.payment_methods.paypal_standard.active").await?[0].value,
        "0"
    );

    sell_in("EUR").await?;
    let product = product(&app, "10.00").await?;
    let shopper = Shopper::new(&app);
    let listed = shopper.prepare(&product).await?;
    assert_eq!(listed, [SMART_BUTTON], "the core lists no method of its own");
    shopper.choose(STANDARD).await.assert_status(403);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_form_does_not_switch_off_the_shops_only_methods(app: Application) -> laravel::Result<()> {
    // With no other payment package, PayPal's two methods are all the shop takes payment with.
    let response = save(
        &app,
        "en",
        "default",
        json!({ "paypal_standard": { "active": 0 }, "paypal_smart_button": { "active": 0 } }),
    )
    .await?;
    response.assert_redirect().assert_session_has(
        "error",
        translator::trans("admin::app.configuration.index.enable-at-least-one-payment", &[]),
    );
    assert!(rows("sales.payment_methods.paypal_standard.active").await?.is_empty());
    assert!(
        rows("sales.payment_methods.paypal_smart_button.active")
            .await?
            .is_empty()
    );

    sell_in("EUR").await?;
    let product = product(&app, "10.00").await?;
    let mut listed = Shopper::new(&app).prepare(&product).await?;
    listed.sort();
    assert_eq!(listed, [SMART_BUTTON, STANDARD]);

    Ok(())
}

fn standard_not_enabled() -> Application {
    storefront(&[
        ("PAYPAL_STANDARD_ENABLED", "false"),
        ("PAYPAL_STANDARD_BUSINESS_ACCOUNT", ""),
    ])
}

#[laravel::test(app = standard_not_enabled)]
async fn switching_a_method_on_in_the_form_alone_does_not_enable_it(app: Application) -> laravel::Result<()> {
    save(&app, "en", "default", json!({ "paypal_standard": standard("Saved") }))
        .await
        .map(|response| saved(&response))?;

    let settings = Settings::of(Method::Standard, Some("default"), Some("en")).await?;
    assert_eq!(settings.business_account.as_deref(), Some("saved-account@example.test"));
    assert!(!settings.enabled, "the environment's switch is the opt-in");

    sell_in("EUR").await?;
    let product = product(&app, "10.00").await?;
    let listed = Shopper::new(&app).prepare(&product).await?;
    assert!(!listed.contains(&STANDARD.to_owned()), "{listed:?}");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_forms_rules_are_kept(app: Application) -> laravel::Result<()> {
    save(
        &app,
        "en",
        "default",
        json!({ "paypal_standard": { "active": 1, "title": "Standard", "business_account": "a@example.test", "sort": "abc" } }),
    )
    .await?
    .assert_unprocessable()
    .assert_invalid(&["sales.payment_methods.paypal_standard.sort"]);
    save(
        &app,
        "en",
        "default",
        json!({ "paypal_smart_button": { "active": 1, "title": "Button", "sort": 0, "sandbox": "maybe" } }),
    )
    .await?
    .assert_unprocessable()
    .assert_invalid(&[
        "sales.payment_methods.paypal_smart_button.sort",
        "sales.payment_methods.paypal_smart_button.sandbox",
    ]);
    assert!(
        rows("sales.payment_methods.paypal_standard.active").await?.is_empty(),
        "nothing saved"
    );
    assert!(
        rows("sales.payment_methods.paypal_smart_button.active")
            .await?
            .is_empty(),
        "nothing saved"
    );

    Ok(())
}

/// The sections are the ones the core's `config('core')` declared, field for field.
#[laravel::test(app = enabled)]
async fn the_sections_are_the_cores_former_ones(_app: Application) -> laravel::Result<()> {
    let mut former: Vec<Value> = serde_json::from_str(include_str!("fixtures/core-sections.json"))?;
    // A label the core's translations no longer carry is the plugin's own line.
    for section in &mut former {
        relabel(section);
        for field in section["fields"].as_array_mut().into_iter().flatten() {
            relabel(field);
        }
    }
    let mut ours = admin_settings::sections();
    ours.sort_by_key(|section| section["key"].as_str().unwrap_or_default().to_owned());
    former.sort_by_key(|section| section["key"].as_str().unwrap_or_default().to_owned());

    assert_eq!(ours, former);

    Ok(())
}

fn relabel(item: &mut Value) {
    for attribute in ["name", "title", "info"] {
        let Some(name) = item[attribute].as_str().and_then(|key| key.strip_prefix(CORE_LABELS)) else {
            continue;
        };
        if let Some((name, own)) = OWN_LABELS.iter().find(|(label, _)| *label == name) {
            item[attribute] = json!(admin_settings::label(name, own));
        }
    }
}

/// The form saved the settings: back to the form with its success message.
fn saved(response: &TestResponse) {
    response.assert_redirect().assert_session_has(
        "success",
        rusty_register::support::translator::trans("admin::app.configuration.index.save-message", &[]),
    );
}
