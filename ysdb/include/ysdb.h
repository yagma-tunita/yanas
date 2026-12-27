#ifndef YSDB_H
#define YSDB_H

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

#define YSDB_OK 0
#define YSDB_ERR_IO 1
#define YSDB_ERR_CORRUPT 2
#define YSDB_ERR_INVALID_ARG 3
#define YSDB_ERR_NOT_FOUND 4
#define YSDB_ERR_EXISTS 5
#define YSDB_ERR_UNSUPPORTED 6
#define YSDB_ERR_SQL_SYNTAX 7
#define YSDB_ERR_SQL_SEMANTIC 8
#define YSDB_ERR_TYPE 9
#define YSDB_ERR_BUSY 10
#define YSDB_ERR_NOMEM 11
#define YSDB_ERR_INTERNAL 12
#define YSDB_ERR_RANGE 13

typedef struct ysdb_db ysdb_db;

typedef void (*ysdb_row_callback)(
    void *user,
    int ncols,
    const char **columns,
    const char **values,
    const int *is_null);

const char *ysdb_version(void);
int ysdb_open(const char *path, ysdb_db **out);
void ysdb_close(ysdb_db *db);
const char *ysdb_errmsg(ysdb_db *db);
int ysdb_exec(ysdb_db *db, const char *sql);
int ysdb_query(ysdb_db *db, const char *sql, ysdb_row_callback callback, void *user);
int ysdb_put(ysdb_db *db, const char *table, const void *key, size_t key_len,
             const void *value, size_t value_len);
int ysdb_get(ysdb_db *db, const char *table, const void *key, size_t key_len,
             void *out, size_t *out_len);
int ysdb_delete(ysdb_db *db, const char *table, const void *key, size_t key_len);
int ysdb_flush(ysdb_db *db);

#ifdef __cplusplus
}
#endif

#endif
