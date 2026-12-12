use laravel::db::{Transaction, col};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("paypal_payments", |table| {
            table.id();
            table.integer("order_id").unique();
            table.foreign(["order_id"]).references("orders", ["id"]).cascade_on_delete();
            table.string("method").length(32);
            table.string("reference").length(64).unique();
            table.big_integer("amount");
            table.string("currency").length(3);
            table.boolean("sandbox").default(true);
            table.string("receiver").length(255).nullable();
            table.string("channel_code").length(255).nullable();
            table.string("status").length(16).default("pending");
            table.string("paypal_status").length(64).nullable();
            table.string("paypal_order_id").length(64).nullable().unique();
            table.integer("attempt").default(1);
            table.string("transaction_id").length(64).nullable().unique();
            table.string("payer_id").length(64).nullable();
            table.timestamp("completed_at").nullable();
            table.timestamps();
            table.check("paypal_payments_status_check", col("status").is_in(["pending", "completed"]));
            table.check(
                "paypal_payments_method_check",
                col("method").is_in(["paypal_standard", "paypal_smart_button"]),
            );
            table.check("paypal_payments_amount_check", col("amount").ge(1));
        })
        .await?;

    tx.schema()
        .create("paypal_notifications", |table| {
            table.id();
            table.big_integer("payment_id").nullable().index();
            table.integer("order_id").nullable().index();
            table.string("kind").length(16);
            table.string("transaction_id").length(64).nullable().index();
            table.string("ipn_track_id").length(64).nullable();
            table.string("txn_type").length(64).nullable();
            table.string("paypal_status").length(64).nullable();
            table.string("outcome").length(32);
            table.timestamps();
        })
        .await
}
