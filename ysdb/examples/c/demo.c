#include "ysdb.h"
#include <stdio.h>

static void print_row(void *user, int ncols, const char **columns,
                      const char **values, const int *is_null) {
    (void)user;
    for (int i = 0; i < ncols; ++i) {
        if (i) printf(" | ");
        if (i == 0) printf("%s: ", columns[i]);
        printf("%s", is_null[i] ? "NULL" : values[i]);
    }
    printf("\n");
}

int main(int argc, char **argv) {
    const char *path = argc > 1 ? argv[1] : "demo_c.yb";
    ysdb_db *db = NULL;
    int rc = ysdb_open(path, &db);
    if (rc != YSDB_OK) {
        fprintf(stderr, "open failed: %d\n", rc);
        return 1;
    }
    const char *setup =
        "CREATE TABLE sensor_data (device_id TEXT PRIMARY KEY, "
        "temperature FLOAT FAMILY cf_metrics) WITH (ttl = '30d', versions = 3)";
    rc = ysdb_exec(db, setup);
    if (rc != YSDB_OK && rc != YSDB_ERR_EXISTS) {
        fprintf(stderr, "create failed: %s\n", ysdb_errmsg(db));
        ysdb_close(db);
        return 1;
    }
    rc = ysdb_exec(db,
                   "INSERT INTO sensor_data (device_id, temperature) "
                   "VALUES ('dev-01', 23.5)");
    if (rc != YSDB_OK) {
        fprintf(stderr, "insert failed: %s\n", ysdb_errmsg(db));
        ysdb_close(db);
        return 1;
    }
    rc = ysdb_query(db,
                    "SELECT device_id, temperature FROM sensor_data ORDER BY device_id DESC",
                    print_row, NULL);
    if (rc != YSDB_OK) {
        fprintf(stderr, "query failed: %s\n", ysdb_errmsg(db));
    }
    ysdb_flush(db);
    ysdb_close(db);
    return rc == YSDB_OK ? 0 : 1;
}
