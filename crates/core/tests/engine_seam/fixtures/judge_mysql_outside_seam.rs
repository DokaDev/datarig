//! A judge picked by its engine's name outside the seam: a marker; the dialect's own is not.
use datarig_core::sql::dialect::MySqlMode;
use datarig_core::sql::risk::mysql::{self, Judge};

fn on_mysql(mode: MySqlMode) -> Judge {
    Judge::mysql(mode)
}

fn on_mariadb(sql: &str) -> bool {
    let mode = MySqlMode::default();
    mysql::classify(sql, mysql::Judge::mariadb(mode)).read_write
}

fn of_the_dialect(j: Judge) -> Judge {
    j.without_sequences()
}
