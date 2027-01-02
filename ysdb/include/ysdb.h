#ifndef YSDB_H
#define YSDB_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Status codes. Numeric values are ABI-stable and match the Rust ErrCode
 * discriminants; they never change across ysdb versions. */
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
#define YSDB_ERR_READ_ONLY 14

/* Opaque handles. */
typedef struct ysdb_db ysdb_db;
typedef struct ysdb_stmt ysdb_stmt;

/* Return values of ysdb_step(). */
#define YSDB_ROW 1
#define YSDB_DONE 0

/* Row callback for ysdb_query(). Column names and string values are borrowed
 * C strings valid only for the duration of the callback; check is_null[i]
 * before reading values[i]. */
typedef void (*ysdb_row_callback)(
    void *user,
    int ncols,
    const char **columns,
    const char **values,
    const int *is_null);

/* Library version string (same value as Cargo package version). */
const char *ysdb_version(void);

/* Open (or create) a database at path. On success stores the handle in *out
 * and returns YSDB_OK. */
int ysdb_open(const char *path, ysdb_db **out);

/* Extended open options. Fill with ysdb_config_default() first, then change
 * fields. size must equal sizeof(ysdb_config). sync_mode: 0=Full (default),
 * 1=Normal. replay_mode: 0=Lenient (default), 1=Strict. Flags are 0/1.
 * read_only=1 opens without mutating data/WAL/manifest, takes a shared lock
 * and rejects mutations with YSDB_ERR_READ_ONLY. Passing NULL config to
 * ysdb_open_with_config uses defaults. */
typedef struct ysdb_config {
    uint64_t size;
    int32_t sync_mode;
    int32_t replay_mode;
    int32_t create_if_missing;
    int32_t verify_on_open;
    uint64_t auto_flush_entries;
    uint64_t max_changes;
    uint64_t max_key_bytes;
    uint64_t max_qualifier_bytes;
    uint64_t max_value_bytes;
    uint64_t max_batch_ops;
    uint64_t max_name_bytes;
    uint64_t log_retention_bytes;
    uint64_t compaction_fanout;
    int32_t read_only;
} ysdb_config;

int ysdb_config_default(ysdb_config *out);
int ysdb_open_with_config(const char *path, const ysdb_config *cfg, ysdb_db **out);

/* Close a database handle. Passing NULL is a no-op. */
void ysdb_close(ysdb_db *db);

/* Last error message for the handle. Valid until the next API call on db. */
const char *ysdb_errmsg(ysdb_db *db);

/* Execute one or more semicolon-separated SQL statements. */
int ysdb_exec(ysdb_db *db, const char *sql);

/* Execute a single SELECT and invoke callback for each result row. Passing a
 * NULL callback discards rows. */
int ysdb_query(ysdb_db *db, const char *sql, ysdb_row_callback callback, void *user);

/* Key/value helpers on the auto-created table (cf_default, qualifier "v"). */
int ysdb_put(ysdb_db *db, const char *table, const void *key, size_t key_len,
             const void *value, size_t value_len);

/* Fetch a value. *out_len is both input (capacity of out) and output (required
 * or written length). Pass out = NULL to query the required size in *out_len
 * (returns YSDB_OK). If out != NULL and the capacity is too small, returns
 * YSDB_ERR_RANGE and stores the required size in *out_len. Missing keys return
 * YSDB_ERR_NOT_FOUND with *out_len = 0. */
int ysdb_get(ysdb_db *db, const char *table, const void *key, size_t key_len,
             void *out, size_t *out_len);

int ysdb_delete(ysdb_db *db, const char *table, const void *key, size_t key_len);

/* Prepared statement. ysdb_prepare() executes the statement and buffers its
 * result rows; statements without result rows yield an empty cursor. */
int ysdb_prepare(ysdb_db *db, const char *sql, ysdb_stmt **out);
/* Advance to the next row: YSDB_ROW, YSDB_DONE or a negative/error code. */
int ysdb_step(ysdb_stmt *stmt);
int ysdb_column_count(ysdb_stmt *stmt);
const char *ysdb_column_name(ysdb_stmt *stmt, int idx);
/* Returns NULL when the column is SQL NULL or idx is out of range. */
const char *ysdb_column_text(ysdb_stmt *stmt, int idx);
int ysdb_column_is_null(ysdb_stmt *stmt, int idx);
int ysdb_column_int64(ysdb_stmt *stmt, int idx, int64_t *out);
int ysdb_column_double(ysdb_stmt *stmt, int idx, double *out);
void ysdb_finalize(ysdb_stmt *stmt);

/* Flush memtables to SSTables and rotate the active log segment. */
int ysdb_flush(ysdb_db *db);

/* fsync the active WAL segment (explicit durability point for Normal sync mode). */
int ysdb_sync(ysdb_db *db);

/* Explicit DML transactions. ysdb_begin starts a transaction, ysdb_commit
 * writes all staged operations as one atomic WAL record, ysdb_rollback
 * restores the previous in-memory state (no WAL bytes were written).
 * Schema/snapshot DDL, flush, compaction, backup/prune and replication
 * maintenance return YSDB_ERR_BUSY while a transaction is active.
 * ysdb_in_transaction returns 1 while a transaction is open, else 0. */
int ysdb_begin(ysdb_db *db);
int ysdb_commit(ysdb_db *db);
int ysdb_rollback(ysdb_db *db);
int ysdb_in_transaction(ysdb_db *db);

/* Savepoints inside an active transaction. */
int ysdb_savepoint(ysdb_db *db, const char *name);
int ysdb_rollback_to_savepoint(ysdb_db *db, const char *name);
int ysdb_release_savepoint(ysdb_db *db, const char *name);

/* Engine counters snapshot. All fields are unsigned 64-bit for ABI stability. */
typedef struct ysdb_stats {
    uint64_t tables;
    uint64_t sst_files;
    uint64_t memtable_entries;
    uint64_t memtable_versions;
    uint64_t sst_bytes;
    uint64_t log_bytes;
    uint64_t changes;
    uint64_t snapshots;
    uint64_t applied_seq;
} ysdb_stats;

int ysdb_get_stats(ysdb_db *db, ysdb_stats *out);

/* Full integrity verification: strict log replay, every SST block CRC and
 * manifest metadata checks. */
typedef struct ysdb_integrity {
    uint64_t tables;
    uint64_t sst_files;
    uint64_t log_segments;
    uint64_t log_batches;
    uint64_t applied_seq;
} ysdb_integrity;

int ysdb_verify(ysdb_db *db, ysdb_integrity *out);

/* Topology binary API: data is the canonical YTOPO001 file format. */
int ysdb_set_topology_bytes(ysdb_db *db, const void *data, size_t len);
/* Query required/copy topology bytes; *inout_len is capacity/required (NULL out queries). */
int ysdb_topology_get_bytes(ysdb_db *db, void *out, size_t *inout_len);
/* Find partition for a row key; *inout_len includes trailing NUL; out_name NULL queries. */
int ysdb_partition_for_key(ysdb_db *db, const void *key, size_t key_len,
                           char *out_name, size_t *inout_len, uint32_t *out_replicas);

/* Typed SQL parameter for ysdb_exec_params. kind: 0=NULL, 1=INT (int_val),
 * 2=FLOAT (float_val), 3=TEXT (NUL-terminated text), 4=BLOB (blob + len). */
typedef struct ysdb_value {
    int32_t kind;
    int64_t int_val;
    double float_val;
    const char *text;
    const void *blob;
    size_t len;
} ysdb_value;

int ysdb_exec_params(ysdb_db *db, const char *sql,
                     const ysdb_value *params, size_t nparams);
#ifdef __cplusplus
}
#endif

#endif

