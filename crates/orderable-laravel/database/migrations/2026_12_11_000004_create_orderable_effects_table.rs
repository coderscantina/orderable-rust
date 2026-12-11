use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("orderable_effects", |table| {
            table.id();
            table.string("session_id");
            table.json("effect").nullable();
            table.string("operation_id").length(26).nullable();
            table.string("status").length(16);
            table.integer("attempts").default(0);
            table.text("last_error").nullable();
            table.timestamps();

            table.index(["session_id", "status"]);
        })
        .await
}
