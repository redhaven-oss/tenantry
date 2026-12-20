use laravel::db::{Driver, Transaction};

/// Tables of notes, each with an index of one shape whose first part is the tenant column, or
/// isn't. MySQL hides an index with `INVISIBLE`, MariaDB with `IGNORED`, and only MySQL indexes an
/// expression. A URL of either scheme reaches either server, so the server's version decides. Each
/// index that the delete of a tenant mustn't name sorts before the one that it names. PostgreSQL
/// and SQLite get no table, and the delete skips a table that the connection doesn't have. The
/// name of the last table holds a backtick. The guard reads no tenant in SQL of a table's
/// definition, so it runs in `central`.
const MYSQL: [&str; 9] = [
    "CREATE TABLE notes_by_subject (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) \
     NOT NULL, subject VARCHAR(20) NOT NULL, KEY subject_then_tenant (subject, tenant_id))",
    "CREATE TABLE notes_hidden (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) NOT \
     NULL, subject VARCHAR(20) NOT NULL, KEY hidden_tenant (tenant_id) INVISIBLE)",
    "CREATE TABLE notes_hidden_beside (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id \
     VARCHAR(64) NOT NULL, subject VARCHAR(20) NOT NULL, KEY a_hidden_tenant (tenant_id) \
     INVISIBLE, KEY tenant (tenant_id))",
    "CREATE TABLE notes_full_text (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) \
     NOT NULL, subject VARCHAR(20) NOT NULL, FULLTEXT KEY a_full_text (tenant_id), KEY tenant \
     (tenant_id))",
    "CREATE TABLE notes_prefix (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) NOT \
     NULL, subject VARCHAR(20) NOT NULL, KEY a_prefix (tenant_id(4)), KEY tenant (tenant_id))",
    "CREATE TABLE notes_expression (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) \
     NOT NULL, subject VARCHAR(20) NOT NULL, KEY a_subject_then_tenant ((LOWER(subject)), \
     tenant_id), KEY tenant (tenant_id))",
    "CREATE TABLE notes_primary (id BIGINT AUTO_INCREMENT, tenant_id VARCHAR(64) NOT NULL, \
     subject VARCHAR(20) NOT NULL, PRIMARY KEY (tenant_id, id), KEY by_id (id), KEY a_tenant \
     (tenant_id))",
    "CREATE TABLE notes_hashed (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) NOT \
     NULL, subject VARCHAR(20) NOT NULL, KEY tenant (tenant_id) USING HASH) ENGINE = MEMORY",
    "CREATE TABLE `notes``quoted` (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) \
     NOT NULL, subject VARCHAR(20) NOT NULL, KEY tenant (tenant_id))",
];

const MARIADB: [&str; 9] = [
    "CREATE TABLE notes_by_subject (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) \
     NOT NULL, subject VARCHAR(20) NOT NULL, KEY subject_then_tenant (subject, tenant_id))",
    "CREATE TABLE notes_hidden (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) NOT \
     NULL, subject VARCHAR(20) NOT NULL, KEY hidden_tenant (tenant_id) IGNORED)",
    "CREATE TABLE notes_hidden_beside (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id \
     VARCHAR(64) NOT NULL, subject VARCHAR(20) NOT NULL, KEY a_hidden_tenant (tenant_id) \
     IGNORED, KEY tenant (tenant_id))",
    "CREATE TABLE notes_full_text (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) \
     NOT NULL, subject VARCHAR(20) NOT NULL, FULLTEXT KEY a_full_text (tenant_id), KEY tenant \
     (tenant_id))",
    "CREATE TABLE notes_prefix (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) NOT \
     NULL, subject VARCHAR(20) NOT NULL, KEY a_prefix (tenant_id(4)), KEY tenant (tenant_id))",
    "CREATE TABLE notes_expression (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) \
     NOT NULL, subject VARCHAR(20) NOT NULL, KEY tenant (tenant_id))",
    "CREATE TABLE notes_primary (id BIGINT AUTO_INCREMENT, tenant_id VARCHAR(64) NOT NULL, \
     subject VARCHAR(20) NOT NULL, PRIMARY KEY (tenant_id, id), KEY by_id (id), KEY a_tenant \
     (tenant_id))",
    "CREATE TABLE notes_hashed (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) NOT \
     NULL, subject VARCHAR(20) NOT NULL, KEY tenant (tenant_id) USING HASH) ENGINE = MEMORY",
    "CREATE TABLE `notes``quoted` (id BIGINT AUTO_INCREMENT PRIMARY KEY, tenant_id VARCHAR(64) \
     NOT NULL, subject VARCHAR(20) NOT NULL, KEY tenant (tenant_id))",
];

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    if !matches!(tx.driver(), Driver::MySql | Driver::MariaDb) {
        return Ok(());
    }
    let mariadb = "SELECT CAST(VERSION() LIKE '%MariaDB%' AS SIGNED)";
    let tables = match tx.query(mariadb).scalar::<i64>().await? {
        Some(1) => MARIADB,
        _ => MYSQL,
    };
    for table in tables {
        redhaven_tenantry::central(|| tx.query(table).statement()).await?;
    }

    Ok(())
}
