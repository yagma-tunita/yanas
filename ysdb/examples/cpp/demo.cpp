#include "ysdb.h"
#include <cstdio>

int main(int argc, char **argv) {
    const char *path = argc > 1 ? argv[1] : "demo_cpp.yb";
    std::printf("ysdb version: %s\n", ysdb_version());
    ysdb_db *db = nullptr;
    int rc = ysdb_open(path, &db);
    if (rc != YSDB_OK) {
        std::fprintf(stderr, "open failed: %d\n", rc);
        return 1;
    }
    rc = ysdb_exec(db,
                   "CREATE TABLE IF NOT EXISTS items "
                   "(id INT PRIMARY KEY, name TEXT, weight FLOAT)");
    if (rc != YSDB_OK) {
        std::fprintf(stderr, "create failed: %s\n", ysdb_errmsg(db));
        ysdb_close(db);
        return 1;
    }
    rc = ysdb_exec(db, "INSERT INTO items VALUES (1, 'bolt', 2.5)");
    if (rc != YSDB_OK) {
        std::fprintf(stderr, "insert failed: %s\n", ysdb_errmsg(db));
        ysdb_close(db);
        return 1;
    }
    ysdb_stmt *stmt = nullptr;
    rc = ysdb_prepare(db, "SELECT id, name, weight FROM items ORDER BY id", &stmt);
    if (rc != YSDB_OK) {
        std::fprintf(stderr, "prepare failed: %s\n", ysdb_errmsg(db));
        ysdb_close(db);
        return 1;
    }
    while (ysdb_step(stmt) == YSDB_ROW) {
        int64_t id = 0;
        double weight = 0.0;
        ysdb_column_int64(stmt, 0, &id);
        ysdb_column_double(stmt, 2, &weight);
        const char *name = ysdb_column_text(stmt, 1);
        std::printf("%lld | %s | %.2f\n", static_cast<long long>(id),
                    name ? name : "NULL", weight);
    }
    ysdb_finalize(stmt);
    ysdb_flush(db);
    ysdb_close(db);
    return 0;
}
