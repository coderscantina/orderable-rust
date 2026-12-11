use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("orderable_sessions", |table| {
            table.string("id").primary();
            table.json("state");
            table.string("stage").length(16).index();
            table.big_integer("version");
            table.timestamp("authorized_at").nullable();
            table.timestamps();
        })
        .await
}
