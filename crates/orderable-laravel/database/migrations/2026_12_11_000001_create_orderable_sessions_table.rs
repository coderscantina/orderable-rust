use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("orderable_sessions", |table| {
            table.string("id").primary();
            table.json("state");
            table.string("stage").length(16).index();
            table.big_integer("version");
            table.timestamps();
        })
        .await
}
