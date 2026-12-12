//! The plugin's own strings in the storefront's current locale. The method names, the errors and
//! the cancellation notice come in the 23 locales the core's built-in PayPal had; the payment
//! pages and order comments in English and Polish, the other locales falling back to English. The
//! admin labels the core's translations may no longer carry come in the 23 locales as well.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde_json::Value;

static CATALOGS: LazyLock<HashMap<&'static str, HashMap<String, String>>> = LazyLock::new(|| {
    [
        ("ar", include_str!("../resources/lang/ar.json")),
        ("bn", include_str!("../resources/lang/bn.json")),
        ("ca", include_str!("../resources/lang/ca.json")),
        ("de", include_str!("../resources/lang/de.json")),
        ("en", include_str!("../resources/lang/en.json")),
        ("es", include_str!("../resources/lang/es.json")),
        ("fa", include_str!("../resources/lang/fa.json")),
        ("fr", include_str!("../resources/lang/fr.json")),
        ("he", include_str!("../resources/lang/he.json")),
        ("hi_IN", include_str!("../resources/lang/hi_IN.json")),
        ("id", include_str!("../resources/lang/id.json")),
        ("it", include_str!("../resources/lang/it.json")),
        ("ja", include_str!("../resources/lang/ja.json")),
        ("nl", include_str!("../resources/lang/nl.json")),
        ("pl", include_str!("../resources/lang/pl.json")),
        ("pt_BR", include_str!("../resources/lang/pt_BR.json")),
        ("ro", include_str!("../resources/lang/ro.json")),
        ("ru", include_str!("../resources/lang/ru.json")),
        ("sin", include_str!("../resources/lang/sin.json")),
        ("sw", include_str!("../resources/lang/sw.json")),
        ("tr", include_str!("../resources/lang/tr.json")),
        ("uk", include_str!("../resources/lang/uk.json")),
        ("zh_CN", include_str!("../resources/lang/zh_CN.json")),
    ]
    .into_iter()
    .map(|(locale, json)| {
        (
            locale,
            flatten(&serde_json::from_str(json).expect("the plugin's translations parse")),
        )
    })
    .collect()
});

/// The storefront's locale, when the plugin speaks it, else English.
pub fn locale() -> String {
    let locale = laravel::context::Context::current()
        .map(|_| rusty_register::support::translator::locale())
        .unwrap_or_else(|| "en".to_owned());

    if CATALOGS.contains_key(locale.as_str()) {
        locale
    } else {
        "en".to_owned()
    }
}

/// The string under `key`, or the key itself when no locale has it.
pub fn get(key: &str) -> String {
    get_with(key, &[])
}

/// The string under `key` with its `:placeholders` replaced.
pub fn get_with(key: &str, replace: &[(&str, &str)]) -> String {
    let line = CATALOGS
        .get(locale().as_str())
        .and_then(|catalog| catalog.get(key))
        .or_else(|| CATALOGS["en"].get(key))
        .cloned()
        .unwrap_or_else(|| key.to_owned());

    rusty_register::support::translator::make_replacements(&line, replace)
}

/// The string under `key` in `locale`, else in English.
pub fn get_in(locale: &str, key: &str) -> String {
    CATALOGS
        .get(locale)
        .and_then(|catalog| catalog.get(key))
        .or_else(|| CATALOGS["en"].get(key))
        .cloned()
        .unwrap_or_else(|| key.to_owned())
}

/// Every string of the current locale, for the views.
pub fn all() -> Value {
    let mut strings = CATALOGS["en"].clone();

    if let Some(catalog) = CATALOGS.get(locale().as_str()) {
        strings.extend(catalog.clone());
    }

    serde_json::to_value(strings).unwrap_or_default()
}

fn flatten(value: &Value) -> HashMap<String, String> {
    let mut strings = HashMap::new();
    walk(value, "", &mut strings);
    strings
}

fn walk(value: &Value, prefix: &str, strings: &mut HashMap<String, String>) {
    match value {
        Value::Object(entries) => {
            for (key, value) in entries {
                let key = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                walk(value, &key, strings);
            }
        }
        Value::String(line) => {
            strings.insert(prefix.to_owned(), line.clone());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_locale_names_both_methods_and_their_errors() {
        for (locale, catalog) in CATALOGS.iter() {
            for key in [
                "paypal_standard.title",
                "paypal_smart_button.title",
                "errors.something-went-wrong",
                "errors.payment-cancelled",
                "admin.standard-section",
                "admin.standard-section-info",
                "admin.smart-button-section",
                "admin.smart-button-section-info",
                "admin.business-account",
                "admin.client-id-info",
                "admin.client-secret-info",
            ] {
                assert!(catalog.contains_key(key), "{locale} lacks {key}");
            }
        }
    }

    #[test]
    fn english_and_polish_have_the_same_strings() {
        let mut english: Vec<_> = CATALOGS["en"].keys().collect();
        let mut polish: Vec<_> = CATALOGS["pl"].keys().collect();
        english.sort();
        polish.sort();

        assert_eq!(english, polish);
    }
}
