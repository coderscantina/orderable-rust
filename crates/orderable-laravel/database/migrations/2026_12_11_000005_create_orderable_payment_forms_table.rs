use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("orderable_payment_forms", |table| {
            table.string("session_id").primary();
            table.integer("attempt");
            table.string("provider").length(64);
            table.text("token");
            table.timestamp("created_at").nullable();
        })
        .await
}
