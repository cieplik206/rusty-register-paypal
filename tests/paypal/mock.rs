//! PayPal as the plugin's HTTP client sees it, faked with `client::fake()`: the OAuth token, the
//! Orders v2 API (orders kept by `PayPal-Request-Id`, approved by the test playing the shopper,
//! captured once) and the IPN postback.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use base64::Engine;
use laravel::http::client::{self, FakeHandler, HttpFake, Request};
use serde_json::{Value, json};

pub const CLIENT_ID: &str = "mock-paypal-client-7f3a";
pub const CLIENT_SECRET: &str = "mock-paypal-secret-9c2e";
pub const BUSINESS: &str = "shop@example.test";

#[derive(Default)]
pub struct State {
    pub orders: HashMap<String, Value>,
    pub request_ids: HashMap<String, String>,
    pub capture_answers: HashMap<String, Value>,
    pub created: usize,
    pub captures: usize,
    /// What the IPN postback answers: `VERIFIED`, `INVALID`, or `down` for no answer at all.
    pub postback: String,
    pub postbacks: Vec<String>,
    /// The next capture is declined by the shopper's bank.
    pub decline_next: bool,
    /// The next capture is made, and its answer lost on the way back.
    pub lose_next_capture_answer: bool,
    /// The status captures get: `COMPLETED`, or `PENDING` for a capture held for review.
    pub capture_status: String,
    /// The token endpoint refuses the client.
    pub invalid_client: bool,
    /// PayPal changes the amount of the orders it creates (a tampered or broken answer).
    pub tamper_amount: Option<String>,
}

#[derive(Clone)]
pub struct Paypal {
    state: Arc<Mutex<State>>,
}

impl Paypal {
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The shopper approves the PayPal order in PayPal's window.
    pub fn approve(&self, id: &str) {
        let mut state = self.state();
        let order = state.orders.get_mut(id).expect("PayPal holds the order");
        order["status"] = json!("APPROVED");
        order["payer"] = json!({ "payer_id": "PAYER123", "email_address": "buyer@example.test" });
    }

    pub fn order(&self, id: &str) -> Value {
        self.state().orders.get(id).cloned().expect("PayPal holds the order")
    }

    pub fn set_order(&self, id: &str, order: Value) {
        self.state().orders.insert(id.to_owned(), order);
    }
}

/// Fakes PayPal for the test that keeps the returned handle.
pub fn paypal() -> (Paypal, HttpFake) {
    let state = Arc::new(Mutex::new(State {
        postback: "VERIFIED".to_owned(),
        capture_status: "COMPLETED".to_owned(),
        ..State::default()
    }));
    let shared = Paypal { state: state.clone() };

    let http = client::fake().with("*paypal.com*", move |request: &Request| answer(&shared, request));

    (Paypal { state }, http)
}

fn error(status: u16, name: &str, issue: &str) -> FakeHandler {
    client::response()
        .status(status)
        .json(json!({
            "name": name,
            "message": "The requested action could not be performed.",
            "debug_id": "debug-1",
            "details": [{ "issue": issue }],
        }))
        .into()
}

fn answer(paypal: &Paypal, request: &Request) -> FakeHandler {
    let url = request.url().to_owned();
    let method = request.method().as_str().to_owned();
    let mut state = paypal.state();

    if url.contains("ipnpb.") {
        state
            .postbacks
            .push(String::from_utf8_lossy(request.body()).into_owned());
        return match state.postback.as_str() {
            "down" => client::response().status(503).body("unavailable").into(),
            text => client::response().body(text.to_owned()).into(),
        };
    }

    if url.ends_with("/v1/oauth2/token") {
        let expected = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"))
        );
        if state.invalid_client || request.header("authorization") != Some(expected.as_str()) {
            return client::response()
                .status(401)
                .json(json!({ "error": "invalid_client", "error_description": "Client Authentication failed" }))
                .into();
        }
        return client::response()
            .json(json!({
                "access_token": "A21AA-test-token",
                "token_type": "Bearer",
                "expires_in": 32400,
            }))
            .into();
    }

    if request.header("authorization") != Some("Bearer A21AA-test-token") {
        return client::response()
            .status(401)
            .json(json!({ "error": "invalid_token" }))
            .into();
    }

    let path = url.split("/v2/checkout/orders").nth(1).unwrap_or_default().to_owned();

    if method == "POST" && path.is_empty() {
        let request_id = request.header("paypal-request-id").unwrap_or_default().to_owned();
        if let Some(id) = state.request_ids.get(&request_id).cloned() {
            return client::response().status(201).json(state.orders[&id].clone()).into();
        }

        let body: Value = request.json().unwrap_or(Value::Null);
        state.created += 1;
        let id = format!("PAYPAL-ORDER-{}", state.created);
        let mut unit = body["purchase_units"][0].clone();
        if unit["payee"].is_null() {
            unit["payee"] = json!({ "merchant_id": "SHOPMERCHANT", "email_address": BUSINESS });
        }
        if let Some(value) = &state.tamper_amount {
            unit["amount"]["value"] = json!(value);
        }
        let order = json!({
            "id": id,
            "intent": body["intent"],
            "status": "CREATED",
            "purchase_units": [unit],
            "links": [],
        });
        state.orders.insert(id.clone(), order.clone());
        state.request_ids.insert(request_id, id);
        return client::response().status(201).json(order).into();
    }

    let id = path
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    let Some(order) = state.orders.get(&id).cloned() else {
        return error(404, "RESOURCE_NOT_FOUND", "INVALID_RESOURCE_ID");
    };

    if method == "GET" {
        return client::response().json(order).into();
    }

    if method == "POST" && path.ends_with("/capture") {
        let request_id = request.header("paypal-request-id").unwrap_or_default().to_owned();
        if let Some(answer) = state.capture_answers.get(&request_id) {
            return client::response().status(201).json(answer.clone()).into();
        }
        if order["status"] == "COMPLETED" {
            return error(422, "UNPROCESSABLE_ENTITY", "ORDER_ALREADY_CAPTURED");
        }
        if order["status"] != "APPROVED" {
            return error(422, "UNPROCESSABLE_ENTITY", "ORDER_NOT_APPROVED");
        }
        if std::mem::take(&mut state.decline_next) {
            return error(422, "UNPROCESSABLE_ENTITY", "INSTRUMENT_DECLINED");
        }

        state.captures += 1;
        let mut captured = order.clone();
        captured["status"] = json!("COMPLETED");
        let unit = &captured["purchase_units"][0];
        let capture = json!({
            "id": format!("CAPTURE-{}", state.captures),
            "status": state.capture_status,
            "status_details": if state.capture_status == "PENDING" { json!({ "reason": "PENDING_REVIEW" }) } else { Value::Null },
            "amount": unit["amount"].clone(),
            "custom_id": unit["custom_id"].clone(),
            "final_capture": true,
        });
        captured["purchase_units"][0]["payments"] = json!({ "captures": [capture] });
        state.orders.insert(id, captured.clone());
        state.capture_answers.insert(request_id, captured.clone());

        if std::mem::take(&mut state.lose_next_capture_answer) {
            return client::failed_connection();
        }

        return client::response().status(201).json(captured).into();
    }

    client::response().status(404).into()
}
