use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("orderable_operations", |table| {
            table.string("id").length(26).primary();
            table.string("session_id").index();
            table.integer("attempt").nullable();
            table.string("cancellation_id").nullable();
            table.string("kind").length(16);
            table.string("provider").length(64);
            table.string("provider_tx_id").nullable();
            table.string("provider_op_ref").nullable();
            table.string("state").length(16).index();
            table.json("request");
            table.text("redirect_url").nullable();
            table.timestamps();

            table.index(["provider", "provider_op_ref"]);
        })
        .await
}
