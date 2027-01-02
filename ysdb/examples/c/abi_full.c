#include "ysdb.h"
#include <stdio.h>
#include <string.h>

static int g_rows = 0;
static int g_saw_null = 0;

static void collect(void *user, int ncols, const char **columns,
                    const char **values, const int *is_null) {
    int *count = (int *)user;
    (*count)++;
    for (int i = 0; i < ncols; ++i) {
        if ((columns == NULL) || (columns[i] == NULL) || (columns[i][0] == '\0')) {
            fprintf(stderr, "missing column name\n");
            g_rows = -1;
        }
        if (is_null[i]) {
            g_saw_null = 1;
        } else if (values[i] == NULL) {
            fprintf(stderr, "null value without null flag\n");
            g_rows = -1;
        }
    }
}

#define CHECK(cond, msg)                                                       \
    do {                                                                       \
        if (!(cond)) {                                                         \
            fprintf(stderr, "FAIL: %s (line %d)\n", msg, __LINE__);            \
            return 1;                                                          \
        }                                                                      \
    } while (0)

int main(int argc, char **argv) {
    const char *path = (argc > 1) ? argv[1] : "abi_full.yb";
    CHECK(strcmp(ysdb_version(), "1.0.0") == 0, "version");
    ysdb_db *db = NULL;
    CHECK(ysdb_open(path, &db) == YSDB_OK && db != NULL, "open");
    CHECK(ysdb_exec(db, "CREATE TABLE IF NOT EXISTS t (id INT PRIMARY KEY, name TEXT, score FLOAT)") == YSDB_OK, "create");
    CHECK(ysdb_exec(db, "DELETE FROM t") == YSDB_OK, "clear");
    CHECK(ysdb_exec(db, "INSERT INTO t VALUES (1, 'alice', 2.5)") == YSDB_OK, "insert 1");
    CHECK(ysdb_exec(db, "INSERT INTO t (id) VALUES (2)") == YSDB_OK, "insert 2");
    CHECK(ysdb_exec(db, "SELECT missing FROM t") == YSDB_ERR_SQL_SEMANTIC, "bad sql code");
    CHECK(strstr(ysdb_errmsg(db), "SQL_SEMANTIC") != NULL, "errmsg");

    int qrows = 0;
    CHECK(ysdb_query(db, "SELECT id, name FROM t ORDER BY id", collect, &qrows) == YSDB_OK, "query");
    CHECK(qrows == 2 && g_rows == 0, "query rows");
    CHECK(ysdb_query(db, "SELECT id FROM t", NULL, NULL) == YSDB_OK, "query null cb");

    ysdb_stmt *stmt = NULL;
    CHECK(ysdb_prepare(db, "SELECT id, name, score FROM t ORDER BY id", &stmt) == YSDB_OK, "prepare");
    CHECK(ysdb_column_count(stmt) == 3, "column count");
    CHECK(strcmp(ysdb_column_name(stmt, 0), "id") == 0, "column name");
    CHECK(ysdb_step(stmt) == YSDB_ROW, "step row 1");
    int64_t id = 0;
    double score = 0.0;
    CHECK(ysdb_column_int64(stmt, 0, &id) == YSDB_OK && id == 1, "int64");
    CHECK(strcmp(ysdb_column_text(stmt, 1), "alice") == 0, "text");
    CHECK(ysdb_column_is_null(stmt, 1) == 0, "is null 0");
    CHECK(ysdb_column_double(stmt, 2, &score) == YSDB_OK, "double 1");
    CHECK(score > 2.4 && score < 2.6, "double value");
    CHECK(ysdb_step(stmt) == YSDB_ROW, "step row 2");
    CHECK(ysdb_column_int64(stmt, 0, &id) == YSDB_OK && id == 2, "int64 row2");
    CHECK(ysdb_column_is_null(stmt, 1) == 1, "is null 1");
    CHECK(ysdb_column_text(stmt, 1) == NULL, "null text");
    CHECK(ysdb_column_int64(stmt, 1, &id) == YSDB_ERR_NOT_FOUND, "null int64");
    CHECK(ysdb_step(stmt) == YSDB_DONE, "step done");
    ysdb_finalize(stmt);

    ysdb_stmt *no_rows = NULL;
    CHECK(ysdb_prepare(db, "UPDATE t SET name = 'bob' WHERE id = 1", &no_rows) == YSDB_OK, "prepare affected");
    CHECK(ysdb_column_count(no_rows) == 0, "affected columns");
    CHECK(ysdb_step(no_rows) == YSDB_DONE, "affected step");
    ysdb_finalize(no_rows);

    const char *table = "kv";
    const char *key = "alpha";
    const char *val = "one";
    CHECK(ysdb_put(db, table, key, strlen(key), val, strlen(val)) == YSDB_OK, "kv put");
    size_t need = 0;
    CHECK(ysdb_get(db, table, key, strlen(key), NULL, &need) == YSDB_OK && need == 3, "kv size");
    char small[1];
    size_t small_len = sizeof(small);
    CHECK(ysdb_get(db, table, key, strlen(key), small, &small_len) == YSDB_ERR_RANGE && small_len == 3, "kv range");
    char buf[8];
    size_t out_len = sizeof(buf);
    CHECK(ysdb_get(db, table, key, strlen(key), buf, &out_len) == YSDB_OK && out_len == 3, "kv get");
    CHECK(memcmp(buf, "one", 3) == 0, "kv value");
    CHECK(ysdb_get(db, table, "missing", 7, buf, &out_len) == YSDB_ERR_NOT_FOUND, "kv missing");
    CHECK(ysdb_delete(db, table, key, strlen(key)) == YSDB_OK, "kv delete");
    CHECK(ysdb_sync(db) == YSDB_OK, "sync");
    size_t tlen = 0;
    CHECK(ysdb_topology_get_bytes(db, NULL, &tlen) == YSDB_ERR_NOT_FOUND, "topology none");
    CHECK(ysdb_set_topology_bytes(db, NULL, 0) == YSDB_ERR_INVALID_ARG, "topology null");
    CHECK(ysdb_partition_for_key(db, NULL, 1, NULL, &tlen, NULL) == YSDB_ERR_INVALID_ARG, "partition null");
    CHECK(ysdb_flush(db) == YSDB_OK, "flush");
    CHECK(ysdb_in_transaction(db) == 0, "tx idle");
    CHECK(ysdb_begin(db) == YSDB_OK, "tx begin");
    CHECK(ysdb_in_transaction(db) == 1, "tx active");
    const char *txkey = "txkey";
    const char *txval = "txval";
    CHECK(ysdb_put(db, table, txkey, 5, txval, 5) == YSDB_OK, "tx put");
    CHECK(ysdb_rollback(db) == YSDB_OK, "tx rollback");
    CHECK(ysdb_in_transaction(db) == 0, "tx idle after rollback");
    size_t txneed = 0;
    CHECK(ysdb_get(db, table, txkey, 5, NULL, &txneed) == YSDB_ERR_NOT_FOUND, "tx rollback value");
    CHECK(ysdb_begin(db) == YSDB_OK, "tx begin 2");
    CHECK(ysdb_put(db, table, txkey, 5, txval, 5) == YSDB_OK, "tx put 2");
    CHECK(ysdb_commit(db) == YSDB_OK, "tx commit");
    txneed = 0;
    char txbuf[8];
    size_t txlen = sizeof(txbuf);
    CHECK(ysdb_get(db, table, txkey, 5, txbuf, &txlen) == YSDB_OK && txlen == 5, "tx committed value");
    CHECK(memcmp(txbuf, txval, 5) == 0, "tx committed bytes");
    CHECK(ysdb_delete(db, table, txkey, 5) == YSDB_OK, "tx cleanup");
    CHECK(ysdb_begin(db) == YSDB_OK, "sp begin");
    CHECK(ysdb_savepoint(db, "sp1") == YSDB_OK, "savepoint");
    CHECK(ysdb_savepoint(db, "sp1") == YSDB_ERR_EXISTS, "duplicate savepoint");
    CHECK(ysdb_put(db, table, "spkey", 5, "a", 1) == YSDB_OK, "sp put");
    CHECK(ysdb_rollback_to_savepoint(db, "sp1") == YSDB_OK, "rollback to savepoint");
    txneed = 0;
    CHECK(ysdb_get(db, table, "spkey", 5, NULL, &txneed) == YSDB_ERR_NOT_FOUND, "sp rolled back");
    CHECK(ysdb_release_savepoint(db, "sp1") == YSDB_OK, "release savepoint");
    CHECK(ysdb_release_savepoint(db, "sp1") == YSDB_ERR_NOT_FOUND, "released savepoint gone");
    CHECK(ysdb_rollback(db) == YSDB_OK, "sp rollback tx");
    ysdb_value pv[4];
    memset(pv, 0, sizeof(pv));
    pv[0].kind = 1;
    pv[0].int_val = 10;
    pv[1].kind = 3;
    pv[1].text = "O'Reilly";
    pv[2].kind = 2;
    pv[2].float_val = 3.5;
    pv[3].kind = 4;
    const unsigned char blob_data[2] = {0x01, 0x02};
    pv[3].blob = blob_data;
    pv[3].len = 2;
    CHECK(ysdb_exec_params(db, "INSERT INTO t (id, name, score) VALUES (?, ?, ?)", pv, 3) == YSDB_OK, "exec params ok");
    ysdb_value badv = pv[0];
    badv.kind = 99;
    CHECK(ysdb_exec_params(db, "SELECT id FROM t WHERE id = ?", &badv, 1) == YSDB_ERR_INVALID_ARG, "bad param kind");
    CHECK(ysdb_exec_params(db, "SELECT id FROM t WHERE id = ?", NULL, 1) == YSDB_ERR_INVALID_ARG, "null params");
    CHECK(ysdb_exec_params(db, "SELECT id FROM t WHERE name IS NULL", NULL, 0) == YSDB_OK, "exec params none");
    CHECK(ysdb_exec(db, "DELETE FROM t WHERE id = 10") == YSDB_OK, "params cleanup");
    ysdb_stats st;
    memset(&st, 0, sizeof(st));
    CHECK(ysdb_get_stats(db, &st) == YSDB_OK, "stats");
    CHECK(st.tables >= 1 && st.applied_seq > 0, "stats values");
    ysdb_integrity integ;
    memset(&integ, 0, sizeof(integ));
    CHECK(ysdb_verify(db, &integ) == YSDB_OK, "verify");
    CHECK(integ.tables >= 1 && integ.applied_seq == st.applied_seq, "verify values");
    ysdb_close(db);

    /* Configured open: Normal sync, small auto-flush threshold, invalid config checks. */
    ysdb_config cfg;
    memset(&cfg, 0, sizeof(cfg));
    CHECK(ysdb_config_default(&cfg) == YSDB_OK, "config default");
    CHECK(cfg.size == sizeof(ysdb_config), "config size");
    CHECK(ysdb_config_default(NULL) == YSDB_ERR_INVALID_ARG, "config null");
    cfg.sync_mode = 1;
    cfg.auto_flush_entries = 2;
    cfg.compaction_fanout = 2;
    char cfg_path[1024];
    snprintf(cfg_path, sizeof(cfg_path), "%s.cfg", path);
    ysdb_db *cfgdb = NULL;
    CHECK(ysdb_open_with_config(cfg_path, &cfg, &cfgdb) == YSDB_OK && cfgdb != NULL, "open config");
    CHECK(ysdb_put(cfgdb, "kv", "a", 1, "1", 1) == YSDB_OK, "cfg put a");
    CHECK(ysdb_put(cfgdb, "kv", "b", 1, "2", 1) == YSDB_OK, "cfg put b");
    CHECK(ysdb_put(cfgdb, "kv", "c", 1, "3", 1) == YSDB_OK, "cfg put c");
    ysdb_stats cfg_stats;
    memset(&cfg_stats, 0, sizeof(cfg_stats));
    CHECK(ysdb_get_stats(cfgdb, &cfg_stats) == YSDB_OK, "cfg stats");
    CHECK(cfg_stats.tables >= 1, "cfg tables");
    CHECK(ysdb_verify(cfgdb, &integ) == YSDB_OK, "cfg verify");
    ysdb_close(cfgdb);
    ysdb_config bad = cfg;
    bad.size = 1;
    CHECK(ysdb_open_with_config(cfg_path, &bad, &cfgdb) == YSDB_ERR_INVALID_ARG, "cfg bad size");
    CHECK(ysdb_open_with_config(cfg_path, NULL, &cfgdb) == YSDB_OK && cfgdb != NULL, "open config null");
    ysdb_close(cfgdb);
    ysdb_config ro = cfg;
    ro.read_only = 1;
    ro.create_if_missing = 0;
    CHECK(ysdb_open_with_config(cfg_path, &ro, &cfgdb) == YSDB_OK && cfgdb != NULL, "open read-only");
    CHECK(ysdb_put(cfgdb, "kv", "ro", 2, "x", 1) == YSDB_ERR_READ_ONLY, "read-only rejects put");
    CHECK(ysdb_flush(cfgdb) == YSDB_ERR_READ_ONLY, "read-only rejects flush");
    ysdb_close(cfgdb);
    ysdb_close(NULL);
    ysdb_finalize(NULL);
    CHECK(ysdb_column_count(NULL) == 0, "null count");
    CHECK(ysdb_column_text(NULL, 0) == NULL, "null text");
    CHECK(ysdb_column_is_null(NULL, 0) == 1, "null is_null");
    printf("abi_full ok rows=%d saw_null=%d\n", qrows, g_saw_null);
    return 0;
}





