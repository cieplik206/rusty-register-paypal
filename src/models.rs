//! The plugin's records: the PayPal payment of an order, and what PayPal reported about it.
//!
//! Three states stay apart: the order's status belongs to the core (`pending_payment`, then
//! `processing`), the payment's `status` says whether the order is paid, and `paypal_status` keeps
//! what PayPal last said (`Completed`, `Pending`, `APPROVED`, ...).

use laravel::model::model;
use laravel::time::Timestamp;

/// The PayPal payment of one order.
#[model(table = "paypal_payments")]
pub struct PaypalPayment {
    pub id: i64,
    pub order_id: i32,
    /// `paypal_standard` or `paypal_smart_button`.
    pub method: String,
    /// The unguessable reference in the shopper's payment links, and the `invoice`, `custom` and
    /// `custom_id` PayPal sends back.
    pub reference: String,
    /// The order's grand total in minor units of `currency`, fixed when the payment was opened.
    pub amount: i64,
    pub currency: String,
    /// Whether the payment goes through PayPal's sandbox.
    pub sandbox: bool,
    /// The PayPal account the money must reach: the business account of PayPal Standard, the
    /// merchant id of the Smart Button when one is configured.
    pub receiver: Option<String>,
    pub channel_code: Option<String>,
    #[default]
    pub status: String,
    pub paypal_status: Option<String>,
    /// The Smart Button's PayPal order.
    pub paypal_order_id: Option<String>,
    /// Bumped when a PayPal order can no longer be paid and a new one is created.
    #[default]
    pub attempt: i32,
    /// The PayPal transaction (IPN `txn_id`, or the capture id) that paid the order.
    pub transaction_id: Option<String>,
    pub payer_id: Option<String>,
    pub completed_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl PaypalPayment {
    pub const PENDING: &str = "pending";
    pub const COMPLETED: &str = "completed";

    pub fn is_paid(&self) -> bool {
        self.status == Self::COMPLETED
    }

    pub fn order_key(&self) -> laravel::Result<u32> {
        u32::try_from(self.order_id).map_err(|_| laravel::Error::msg("The order id is out of range."))
    }
}

/// A notification or answer PayPal sent about a payment, and what the plugin did with it. Holds no
/// address or other personal data of the payer.
#[model(table = "paypal_notifications")]
pub struct PaypalNotification {
    pub id: i64,
    pub payment_id: Option<i64>,
    pub order_id: Option<i32>,
    /// `ipn` or `capture`.
    pub kind: String,
    pub transaction_id: Option<String>,
    pub ipn_track_id: Option<String>,
    pub txn_type: Option<String>,
    pub paypal_status: Option<String>,
    pub outcome: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}
