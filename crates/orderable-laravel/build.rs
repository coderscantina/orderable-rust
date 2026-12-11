//! Rebuilds when a migration is added, and turns on the MySQL test suite when
//! `DATABASE_URL` is set.

fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
    println!("cargo::rerun-if-env-changed=DATABASE_URL");
    println!("cargo::rustc-check-cfg=cfg(orderable_database_url)");
    if std::env::var_os("DATABASE_URL").is_some_and(|url| !url.is_empty()) {
        println!("cargo::rustc-cfg=orderable_database_url");
    }
}
