use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("orderable_compensations", |table| {
            table.string("provider").length(64);
            table.string("provider_tx_id");
            table.string("kind").length(16);
            table.string("operation_id").length(26);
            table.string("session_id");
            table.timestamp("created_at").nullable();

            table.primary(["provider", "provider_tx_id", "kind"]);
        })
        .await
}
