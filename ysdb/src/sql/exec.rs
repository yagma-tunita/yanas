use super::parser::Parser;
use super::*;
use super::{semantic, syntax};

fn lit_to_value(col: &ColumnDef, lit: &Literal) -> Result<SqlValue, Err> {
    let ok = match (col.col_type, lit) {
        (ColumnType::Int, Literal::Int(v)) => SqlValue::Int(*v),
        (ColumnType::Float, Literal::Float(v)) => SqlValue::Float(*v),
        (ColumnType::Float, Literal::Int(v)) => SqlValue::Float(*v as f64),
        (ColumnType::Text, Literal::Text(v)) => SqlValue::Text(v.clone()),
        (ColumnType::Blob, Literal::Blob(v)) => SqlValue::Blob(v.clone()),
        (_, Literal::Null) => SqlValue::Null,
        _ => {
            return Err(Err::new(
                ErrCode::TypeMismatch,
                format!("value type does not match column '{}'", col.name),
            ));
        }
    };
    Ok(ok)
}

fn value_to_bytes(col: &ColumnDef, v: &SqlValue) -> Result<Vec<u8>, Err> {
    match (col.col_type, v) {
        (ColumnType::Int, SqlValue::Int(x)) => Ok(x.to_be_bytes().to_vec()),
        (ColumnType::Float, SqlValue::Float(x)) => Ok(x.to_be_bytes().to_vec()),
        (ColumnType::Text, SqlValue::Text(s)) => Ok(s.as_bytes().to_vec()),
        (ColumnType::Blob, SqlValue::Blob(b)) => Ok(b.clone()),
        _ => Err(Err::new(ErrCode::TypeMismatch, "bad internal value")),
    }
}

fn bytes_to_value(col: &ColumnDef, b: &[u8]) -> Result<SqlValue, Err> {
    match col.col_type {
        ColumnType::Int => {
            if b.len() != 8 {
                return Err(Err::new(ErrCode::Corrupt, "bad INT cell length"));
            }
            Ok(SqlValue::Int(i64::from_be_bytes(b.try_into().unwrap())))
        }
        ColumnType::Float => {
            if b.len() != 8 {
                return Err(Err::new(ErrCode::Corrupt, "bad FLOAT cell length"));
            }
            Ok(SqlValue::Float(f64::from_be_bytes(b.try_into().unwrap())))
        }
        ColumnType::Text => String::from_utf8(b.to_vec())
            .map(SqlValue::Text)
            .map_err(|_| Err::new(ErrCode::Corrupt, "bad UTF-8 in TEXT cell")),
        ColumnType::Blob => Ok(SqlValue::Blob(b.to_vec())),
    }
}

/// Order-preserving encoding for signed INT primary keys: flip the sign bit so
/// negative values sort before positive values in unsigned big-endian order.
fn int_pk_bytes(x: i64) -> Vec<u8> {
    ((x as u64) ^ (1u64 << 63)).to_be_bytes().to_vec()
}

fn pk_row_key(col: &ColumnDef, v: &SqlValue, enc: KeyEncoding) -> Result<Vec<u8>, Err> {
    match (col.col_type, v) {
        (ColumnType::Int, SqlValue::Int(x)) => Ok(match enc {
            KeyEncoding::SignedOrder => int_pk_bytes(*x),
            KeyEncoding::LegacyBigEndian => x.to_be_bytes().to_vec(),
        }),
        (ColumnType::Text, SqlValue::Text(s)) => Ok(s.as_bytes().to_vec()),
        _ => Err(Err::new(ErrCode::TypeMismatch, "bad primary key value")),
    }
}

fn decode_pk_value(col: &ColumnDef, bytes: &[u8], enc: KeyEncoding) -> Option<SqlValue> {
    match col.col_type {
        ColumnType::Int => {
            if bytes.len() != 8 {
                return None;
            }
            let raw: [u8; 8] = bytes.try_into().ok()?;
            let v = match enc {
                KeyEncoding::SignedOrder => (u64::from_be_bytes(raw) ^ (1u64 << 63)) as i64,
                KeyEncoding::LegacyBigEndian => i64::from_be_bytes(raw),
            };
            Some(SqlValue::Int(v))
        }
        ColumnType::Text => String::from_utf8(bytes.to_vec()).ok().map(SqlValue::Text),
        _ => None,
    }
}

fn col_lookup<'a>(schema: &'a TableSchema, name: &str) -> Result<&'a ColumnDef, Err> {
    schema
        .columns
        .iter()
        .find(|c| c.name == name)
        .ok_or_else(|| semantic(format!("unknown column '{name}'")))
}

fn pk_col(schema: &TableSchema) -> Result<&ColumnDef, Err> {
    let name = schema
        .primary_key
        .as_deref()
        .ok_or_else(|| semantic("table has no primary key"))?;
    col_lookup(schema, name)
}

struct RowRec {
    row_key: Vec<u8>,
    values: BTreeMap<String, SqlValue>,
}

fn pk_bounds(schema: &TableSchema, filter: &Filter) -> Result<(Vec<u8>, Option<Vec<u8>>), Err> {
    let pkc = pk_col(schema)?;
    let mut start: Vec<u8> = Vec::new();
    let mut end: Option<Vec<u8>> = None;
    let apply_start = |s: &mut Vec<u8>, v: Vec<u8>| {
        if v > *s {
            *s = v;
        }
    };
    let apply_end = |e: &mut Option<Vec<u8>>, v: Vec<u8>| match e {
        Some(old) if v < *old => *old = v,
        None => *e = Some(v),
        _ => {}
    };
    let group = if filter.len() == 1 {
        &filter[0]
    } else {
        return Ok((Vec::new(), None));
    };
    for p in group {
        if p.column != pkc.name {
            continue;
        }
        if matches!(p.op, CmpOp::IsNull | CmpOp::IsNotNull) || matches!(p.value, Literal::Null) {
            continue;
        }
        let v = lit_to_value(pkc, &p.value)?;
        let rk = pk_row_key(pkc, &v, schema.key_encoding)?;
        let (rstart, rend) = crate::core::keys::row_range(&rk);
        match p.op {
            CmpOp::Eq => {
                apply_start(&mut start, rstart);
                apply_end(&mut end, rend);
            }
            CmpOp::Lt => apply_end(&mut end, rstart),
            CmpOp::Le => apply_end(&mut end, rend),
            CmpOp::Gt => apply_start(&mut start, rend),
            CmpOp::Ge => apply_start(&mut start, rstart),
            CmpOp::Ne | CmpOp::Like | CmpOp::IsNull | CmpOp::IsNotNull => {}
        }
    }
    Ok((start, end))
}

fn collect_rows(
    db: &mut Database,
    schema: &TableSchema,
    as_of: Option<u64>,
    known_seq: Option<u64>,
    filter: &Filter,
) -> Result<Vec<RowRec>, Err> {
    let mut indexed_rows: Option<(String, Vec<u8>)> = None;
    // The in-memory secondary index tracks current values only, so it must
    // not be used to resolve AS OF / AS KNOWN historical queries.
    if filter.len() == 1 && as_of.is_none() && known_seq.is_none() {
        for p in &filter[0] {
            if !matches!(p.op, CmpOp::Eq) || matches!(p.value, Literal::Null) {
                continue;
            }
            if let Some((iname, _)) = schema.indexes.iter().find(|(_, c)| *c == &p.column) {
                let cdef = col_lookup(schema, &p.column)?;
                let val = lit_to_value(cdef, &p.value)?;
                let bytes = value_to_bytes(cdef, &val)?;
                indexed_rows = Some((iname.clone(), bytes));
                break;
            }
        }
    }
    let cells = if let Some((iname, bytes)) = indexed_rows {
        let mut out = Vec::new();
        for rk in db.lookup_index(&schema.name, &iname, &bytes) {
            let (s, e) = crate::core::keys::row_range(&rk);
            out.extend(db.scan_bounded(&schema.name, &s, Some(&e), None, as_of, known_seq)?);
        }
        out
    } else {
        let (start, end) = pk_bounds(schema, filter)?;
        db.scan_bounded(&schema.name, &start, end.as_deref(), None, as_of, known_seq)?
    };
    let mut by_row: BTreeMap<Vec<u8>, BTreeMap<String, SqlValue>> = BTreeMap::new();
    for c in cells {
        let qname = String::from_utf8_lossy(&c.qualifier).into_owned();
        let Some(col) = schema.columns.iter().find(|col| col.name == qname) else {
            continue;
        };
        let val = bytes_to_value(col, &c.value)?;
        by_row.entry(c.row_key).or_default().insert(qname, val);
    }
    let pkc = pk_col(schema)?;
    let mut out = Vec::with_capacity(by_row.len());
    for (row_key, mut values) in by_row {
        if !values.contains_key(&pkc.name)
            && let Some(v) = decode_pk_value(pkc, &row_key, schema.key_encoding)
        {
            values.insert(pkc.name.clone(), v);
        }
        out.push(RowRec { row_key, values });
    }
    Ok(out)
}

fn like_match(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut resume_t = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '_' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '%' {
            star = Some(pi);
            resume_t = ti;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            resume_t += 1;
            ti = resume_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '%' {
        pi += 1;
    }
    pi == p.len()
}

fn eval_compare(a: &SqlValue, op: &CmpOp, b: &SqlValue) -> Result<bool, Err> {
    if matches!(op, CmpOp::IsNull) {
        return Ok(matches!(a, SqlValue::Null));
    }
    if matches!(op, CmpOp::IsNotNull) {
        return Ok(!matches!(a, SqlValue::Null));
    }
    if matches!(op, CmpOp::Like) {
        let (SqlValue::Text(t), SqlValue::Text(p)) = (a, b) else {
            return Err(Err::new(ErrCode::TypeMismatch, "LIKE requires TEXT"));
        };
        return Ok(like_match(t, p));
    }
    if matches!(a, SqlValue::Null) || matches!(b, SqlValue::Null) {
        return Ok(false);
    }
    let ord = match (a, b) {
        (SqlValue::Int(x), SqlValue::Int(y)) => x.cmp(y),
        (SqlValue::Float(x), SqlValue::Float(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (SqlValue::Text(x), SqlValue::Text(y)) => x.cmp(y),
        (SqlValue::Blob(x), SqlValue::Blob(y)) => x.cmp(y),
        _ => return Err(Err::new(ErrCode::TypeMismatch, "comparison type mismatch")),
    };
    Ok(match op {
        CmpOp::Eq => ord == Ordering::Equal,
        CmpOp::Ne => ord != Ordering::Equal,
        CmpOp::Lt => ord == Ordering::Less,
        CmpOp::Le => ord != Ordering::Greater,
        CmpOp::Gt => ord == Ordering::Greater,
        CmpOp::Ge => ord != Ordering::Less,
        CmpOp::Like | CmpOp::IsNull | CmpOp::IsNotNull => unreachable!(),
    })
}

fn matches_filter(row: &RowRec, filter: &Filter, schema: &TableSchema) -> Result<bool, Err> {
    if filter.is_empty() {
        return Ok(true);
    }
    for group in filter {
        let mut group_ok = true;
        for p in group {
            let col = col_lookup(schema, &p.column)?;
            let rhs = lit_to_value(col, &p.value)?;
            let lhs = row.values.get(&p.column).cloned().unwrap_or(SqlValue::Null);
            if !eval_compare(&lhs, &p.op, &rhs)? {
                group_ok = false;
                break;
            }
        }
        if group_ok {
            return Ok(true);
        }
    }
    Ok(false)
}

fn value_order(a: Option<&SqlValue>, b: Option<&SqlValue>) -> Ordering {
    let a = a.unwrap_or(&SqlValue::Null);
    let b = b.unwrap_or(&SqlValue::Null);
    match (a, b) {
        (SqlValue::Null, SqlValue::Null) => Ordering::Equal,
        (SqlValue::Null, _) => Ordering::Less,
        (_, SqlValue::Null) => Ordering::Greater,
        (SqlValue::Int(x), SqlValue::Int(y)) => x.cmp(y),
        (SqlValue::Float(x), SqlValue::Float(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (SqlValue::Text(x), SqlValue::Text(y)) => x.cmp(y),
        (SqlValue::Blob(x), SqlValue::Blob(y)) => x.cmp(y),
        _ => Ordering::Equal,
    }
}

fn exec_create(db: &mut Database, schema: TableSchema) -> Result<ExecResult, Err> {
    db.create_table(schema)?;
    Ok(ExecResult::Affected { rows: 0 })
}

fn exec_insert(
    db: &mut Database,
    table: &str,
    columns: &[String],
    rows: &[Vec<Literal>],
) -> Result<ExecResult, Err> {
    let schema = db
        .catalog()
        .get(table)
        .ok_or_else(|| semantic(format!("unknown table '{table}'")))?
        .clone();
    let pkc = pk_col(&schema)?;
    let col_names: Vec<String> = if columns.is_empty() {
        schema.columns.iter().map(|c| c.name.clone()).collect()
    } else {
        columns.to_vec()
    };
    let mut col_defs = Vec::new();
    let mut seen_cols = BTreeMap::new();
    for c in &col_names {
        if seen_cols.insert(c.clone(), ()).is_some() {
            return Err(semantic(format!("duplicate column '{c}' in INSERT")));
        }
        let def = col_lookup(&schema, c)?;
        col_defs.push(def.clone());
    }
    let pk_idx = col_names
        .iter()
        .position(|c| c == &pkc.name)
        .ok_or_else(|| semantic("INSERT must include the primary key column"))?;
    let ts = db.now_micros();
    let mut ops = Vec::new();
    for vals in rows {
        if vals.len() != col_defs.len() {
            return Err(semantic(format!(
                "VALUES count {} does not match column count {}",
                vals.len(),
                col_defs.len()
            )));
        }
        let typed: Vec<SqlValue> = col_defs
            .iter()
            .zip(vals.iter())
            .map(|(c, l)| lit_to_value(c, l))
            .collect::<Result<_, _>>()?;
        let row_key = pk_row_key(pkc, &typed[pk_idx], schema.key_encoding)?;
        for (c, v) in col_defs.iter().zip(typed.iter()) {
            if matches!(v, SqlValue::Null) {
                continue;
            }
            let bytes = value_to_bytes(c, v)?;
            ops.push(WriteOp::Put {
                table: table.to_string(),
                row_key: row_key.clone(),
                family: c.family.clone(),
                qualifier: c.name.as_bytes().to_vec(),
                ts: Some(ts),
                value: bytes,
            });
        }
    }
    db.write_batch(ops)?;
    Ok(ExecResult::Affected {
        rows: rows.len() as u64,
    })
}

fn agg_value(
    f: &AggFn,
    arg: &Option<String>,
    rows: &[&RowRec],
    schema: &TableSchema,
) -> Result<(String, SqlValue), Err> {
    match f {
        AggFn::Count => Ok(("COUNT(*)".into(), SqlValue::Int(rows.len() as i64))),
        AggFn::Sum | AggFn::Min | AggFn::Max => {
            let colname = arg
                .as_deref()
                .ok_or_else(|| semantic("aggregate requires a column"))?;
            let cdef = col_lookup(schema, colname)?;
            let vals: Vec<SqlValue> = rows
                .iter()
                .filter_map(|r| r.values.get(colname).cloned())
                .filter(|v| !matches!(v, SqlValue::Null))
                .collect();
            let label = format!(
                "{}({})",
                match f {
                    AggFn::Sum => "SUM",
                    AggFn::Min => "MIN",
                    AggFn::Max => "MAX",
                    AggFn::Count => unreachable!(),
                },
                colname
            );
            let val = match f {
                AggFn::Min => vals
                    .iter()
                    .min_by(|a, b| value_order(Some(a), Some(b)))
                    .cloned()
                    .unwrap_or(SqlValue::Null),
                AggFn::Max => vals
                    .iter()
                    .max_by(|a, b| value_order(Some(a), Some(b)))
                    .cloned()
                    .unwrap_or(SqlValue::Null),
                AggFn::Sum => match cdef.col_type {
                    ColumnType::Int => {
                        let mut sum: i64 = 0;
                        for v in vals {
                            let SqlValue::Int(x) = v else {
                                return Err(Err::new(ErrCode::TypeMismatch, "SUM type mismatch"));
                            };
                            sum = sum
                                .checked_add(x)
                                .ok_or_else(|| Err::new(ErrCode::Range, "SUM overflow"))?;
                        }
                        SqlValue::Int(sum)
                    }
                    ColumnType::Float => {
                        let mut sum = 0.0f64;
                        for v in vals {
                            let SqlValue::Float(x) = v else {
                                return Err(Err::new(ErrCode::TypeMismatch, "SUM type mismatch"));
                            };
                            sum += x;
                        }
                        SqlValue::Float(sum)
                    }
                    _ => {
                        return Err(Err::new(ErrCode::TypeMismatch, "SUM requires INT or FLOAT"));
                    }
                },
                AggFn::Count => unreachable!(),
            };
            Ok((label, val))
        }
    }
}

fn slice_rows<T>(rows: &mut Vec<T>, offset: Option<u64>, limit: Option<u64>) {
    let off = usize::try_from(offset.unwrap_or(0)).unwrap_or(usize::MAX);
    if off >= rows.len() {
        rows.clear();
    } else if off > 0 {
        rows.drain(..off);
    }
    if let Some(limit) = limit {
        let lim = usize::try_from(limit).unwrap_or(usize::MAX);
        if rows.len() > lim {
            rows.truncate(lim);
        }
    }
}

fn coerce_literal(lhs: &SqlValue, lit: &Literal) -> Result<SqlValue, Err> {
    match (lhs, lit) {
        (SqlValue::Int(_), Literal::Int(v)) => Ok(SqlValue::Int(*v)),
        (SqlValue::Float(_), Literal::Float(v)) => Ok(SqlValue::Float(*v)),
        (SqlValue::Float(_), Literal::Int(v)) => Ok(SqlValue::Float(*v as f64)),
        (SqlValue::Text(_), Literal::Text(v)) => Ok(SqlValue::Text(v.clone())),
        (SqlValue::Blob(_), Literal::Blob(v)) => Ok(SqlValue::Blob(v.clone())),
        (_, Literal::Null) => Ok(SqlValue::Null),
        _ => Err(Err::new(
            ErrCode::TypeMismatch,
            "HAVING literal type mismatch",
        )),
    }
}

fn exec_group_select(
    schema: &TableSchema,
    stmt: &SelectStmt,
    filtered: &[RowRec],
) -> Result<ExecResult, Err> {
    if !stmt.having.is_empty() && stmt.group_by.is_empty() {
        return Err(semantic("HAVING requires GROUP BY"));
    }
    for g in &stmt.group_by {
        col_lookup(schema, g)?;
    }
    for cond in &stmt.having {
        if !matches!(cond.agg, AggFn::Count) {
            let arg = cond
                .arg
                .as_deref()
                .ok_or_else(|| semantic("aggregate requires a column"))?;
            col_lookup(schema, arg)?;
        }
    }
    let mut groups: Vec<(Vec<SqlValue>, Vec<&RowRec>)> = Vec::new();
    for r in filtered {
        let key: Vec<SqlValue> = stmt
            .group_by
            .iter()
            .map(|c| r.values.get(c).cloned().unwrap_or(SqlValue::Null))
            .collect();
        if let Some(g) = groups.iter_mut().find(|(k, _)| {
            k.len() == key.len()
                && k.iter()
                    .zip(key.iter())
                    .all(|(a, b)| value_order(Some(a), Some(b)) == Ordering::Equal)
        }) {
            g.1.push(r);
        } else {
            groups.push((key, vec![r]));
        }
    }
    groups.sort_by(|a, b| {
        for (x, y) in a.0.iter().zip(b.0.iter()) {
            let ord = value_order(Some(x), Some(y));
            if ord != Ordering::Equal {
                return ord;
            }
        }
        Ordering::Equal
    });
    if !stmt.order.is_empty() {
        let mut order_positions = Vec::new();
        for o in &stmt.order {
            let pos = stmt
                .group_by
                .iter()
                .position(|g| g == &o.column)
                .ok_or_else(|| {
                    semantic(format!("ORDER BY '{}' must be a GROUP BY column", o.column))
                })?;
            order_positions.push((pos, o.desc));
        }
        groups.sort_by(|a, b| {
            for (pos, desc) in &order_positions {
                let mut ord = value_order(Some(&a.0[*pos]), Some(&b.0[*pos]));
                if *desc {
                    ord = ord.reverse();
                }
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            Ordering::Equal
        });
    }
    let mut columns = Vec::new();
    for item in &stmt.items {
        match item {
            SelectItem::Column(c) => {
                if !stmt.group_by.contains(c) {
                    return Err(semantic(format!("column '{c}' must appear in GROUP BY")));
                }
                columns.push(c.clone());
            }
            SelectItem::Aggregate(f, arg) => {
                let (label, _) = agg_value(f, arg, &[], schema)?;
                columns.push(label);
            }
            SelectItem::Star | SelectItem::History(_) => {
                return Err(semantic("invalid select item with GROUP BY"));
            }
        }
    }
    let mut out_rows = Vec::new();
    for (key, rows) in &groups {
        let mut keep = true;
        for cond in &stmt.having {
            let (_, lhs) = agg_value(&cond.agg, &cond.arg, rows, schema)?;
            let rhs = coerce_literal(&lhs, &cond.value)?;
            if !eval_compare(&lhs, &cond.op, &rhs)? {
                keep = false;
                break;
            }
        }
        if !keep {
            continue;
        }
        let mut row = Vec::new();
        for item in &stmt.items {
            match item {
                SelectItem::Column(c) => {
                    let idx = stmt.group_by.iter().position(|g| g == c).unwrap();
                    row.push(key[idx].clone());
                }
                SelectItem::Aggregate(f, arg) => {
                    let (_, v) = agg_value(f, arg, rows, schema)?;
                    row.push(v);
                }
                _ => unreachable!(),
            }
        }
        out_rows.push(row);
    }
    slice_rows(&mut out_rows, stmt.offset, stmt.limit);
    Ok(ExecResult::Rows(QueryResult {
        columns,
        rows: out_rows,
    }))
}

fn join_col_def<'a>(
    left: &'a TableSchema,
    right: &'a TableSchema,
    col: &str,
) -> Result<(&'a ColumnDef, &'a str, String), Err> {
    if let Some((q, c)) = col.split_once('.') {
        if q == left.name {
            return Ok((
                col_lookup(left, c)?,
                left.name.as_str(),
                format!("{}.{}", left.name, c),
            ));
        }
        if q == right.name {
            return Ok((
                col_lookup(right, c)?,
                right.name.as_str(),
                format!("{}.{}", right.name, c),
            ));
        }
        return Err(semantic(format!(
            "unknown table qualifier '{q}' in '{col}'"
        )));
    }
    let l = left.columns.iter().find(|c| c.name == col);
    let r = right.columns.iter().find(|c| c.name == col);
    match (l, r) {
        (Some(_), Some(_)) => Err(semantic(format!(
            "ambiguous column '{col}'; qualify it with a table name"
        ))),
        (Some(d), None) => Ok((d, left.name.as_str(), col.to_string())),
        (None, Some(d)) => Ok((d, right.name.as_str(), col.to_string())),
        (None, None) => Err(semantic(format!("unknown column '{col}'"))),
    }
}

fn join_row_values(
    left: &TableSchema,
    lrow: Option<&RowRec>,
    right: &TableSchema,
    rrow: Option<&RowRec>,
) -> BTreeMap<String, SqlValue> {
    let mut vals = BTreeMap::new();
    for c in &left.columns {
        let v = lrow
            .and_then(|r| r.values.get(&c.name).cloned())
            .unwrap_or(SqlValue::Null);
        vals.insert(format!("{}.{}", left.name, c.name), v.clone());
        if !right.columns.iter().any(|r| r.name == c.name) {
            vals.insert(c.name.clone(), v);
        }
    }
    for c in &right.columns {
        let v = rrow
            .and_then(|r| r.values.get(&c.name).cloned())
            .unwrap_or(SqlValue::Null);
        vals.insert(format!("{}.{}", right.name, c.name), v.clone());
        if !left.columns.iter().any(|l| l.name == c.name) {
            vals.insert(c.name.clone(), v);
        }
    }
    vals
}

fn matches_join_filter(
    row: &RowRec,
    filter: &Filter,
    left: &TableSchema,
    right: &TableSchema,
) -> Result<bool, Err> {
    if filter.is_empty() {
        return Ok(true);
    }
    for group in filter {
        let mut group_ok = true;
        for p in group {
            let (cdef, _, key) = join_col_def(left, right, &p.column)?;
            let rhs = lit_to_value(cdef, &p.value)?;
            let lhs = row.values.get(&key).cloned().unwrap_or(SqlValue::Null);
            if !eval_compare(&lhs, &p.op, &rhs)? {
                group_ok = false;
                break;
            }
        }
        if group_ok {
            return Ok(true);
        }
    }
    Ok(false)
}

fn exec_join_select(
    db: &mut Database,
    stmt: &SelectStmt,
    join: &JoinSpec,
    known_seq: Option<u64>,
) -> Result<ExecResult, Err> {
    if !stmt.group_by.is_empty() || !stmt.having.is_empty() {
        return Err(semantic("GROUP BY/HAVING are not supported with JOIN"));
    }
    for item in &stmt.items {
        if matches!(item, SelectItem::Aggregate(_, _) | SelectItem::History(_)) {
            return Err(semantic(
                "aggregates and HISTORY are not supported with JOIN",
            ));
        }
    }
    if stmt.table == join.table {
        return Err(semantic("self JOIN is not supported"));
    }
    let left = db
        .catalog()
        .get(&stmt.table)
        .ok_or_else(|| semantic(format!("unknown table '{}'", stmt.table)))?
        .clone();
    let right = db
        .catalog()
        .get(&join.table)
        .ok_or_else(|| semantic(format!("unknown table '{}'", join.table)))?
        .clone();
    let (_, left_table, left_key) = join_col_def(&left, &right, &join.left)?;
    let (_, right_table, right_key) = join_col_def(&left, &right, &join.right)?;
    if left_table == right_table {
        return Err(semantic(
            "JOIN ON must compare a column from each of the two tables",
        ));
    }
    for group in &stmt.filter {
        for p in group {
            join_col_def(&left, &right, &p.column)?;
        }
    }
    let mut order_keys = Vec::new();
    for o in &stmt.order {
        let (_, _, key) = join_col_def(&left, &right, &o.column)?;
        order_keys.push((key, o.desc));
    }
    let empty: Filter = Vec::new();
    let lrows = collect_rows(db, &left, stmt.as_of, known_seq, &empty)?;
    let rrows = collect_rows(db, &right, stmt.as_of, known_seq, &empty)?;
    let left_col = left_key.rsplit('.').next().unwrap_or(&left_key);
    let right_col = right_key.rsplit('.').next().unwrap_or(&right_key);
    let mut joined = Vec::new();
    let mut right_matched = vec![false; rrows.len()];
    for lr in &lrows {
        let mut matched = false;
        for (ri, rr) in rrows.iter().enumerate() {
            let lv = lr.values.get(left_col).cloned().unwrap_or(SqlValue::Null);
            let rv = rr.values.get(right_col).cloned().unwrap_or(SqlValue::Null);
            if !eval_compare(&lv, &CmpOp::Eq, &rv)? {
                continue;
            }
            matched = true;
            right_matched[ri] = true;
            let values = join_row_values(&left, Some(lr), &right, Some(rr));
            let mut row_key = lr.row_key.clone();
            row_key.push(0);
            row_key.extend_from_slice(&rr.row_key);
            let row = RowRec { row_key, values };
            if matches_join_filter(&row, &stmt.filter, &left, &right)? {
                joined.push(row);
            }
        }
        if !matched && matches!(join.kind, JoinKind::Left | JoinKind::Full) {
            let values = join_row_values(&left, Some(lr), &right, None);
            let mut row_key = lr.row_key.clone();
            row_key.push(0);
            let row = RowRec { row_key, values };
            if matches_join_filter(&row, &stmt.filter, &left, &right)? {
                joined.push(row);
            }
        }
    }
    if matches!(join.kind, JoinKind::Right | JoinKind::Full) {
        for (ri, rr) in rrows.iter().enumerate() {
            if right_matched[ri] {
                continue;
            }
            let values = join_row_values(&left, None, &right, Some(rr));
            let mut row_key = vec![0, 0];
            row_key.extend_from_slice(&rr.row_key);
            let row = RowRec { row_key, values };
            if matches_join_filter(&row, &stmt.filter, &left, &right)? {
                joined.push(row);
            }
        }
    }
    let mut columns = Vec::new();
    let mut projections: Vec<(String, String)> = Vec::new();
    for item in &stmt.items {
        match item {
            SelectItem::Star => {
                for c in &left.columns {
                    let label = format!("{}.{}", left.name, c.name);
                    columns.push(label.clone());
                    projections.push((label.clone(), label));
                }
                for c in &right.columns {
                    let label = format!("{}.{}", right.name, c.name);
                    columns.push(label.clone());
                    projections.push((label.clone(), label));
                }
            }
            SelectItem::Column(c) => {
                let (_, _, key) = join_col_def(&left, &right, c)?;
                columns.push(c.clone());
                projections.push((c.clone(), key));
            }
            _ => unreachable!(),
        }
    }
    joined.sort_by(|a, b| {
        for (key, desc) in &order_keys {
            let av = a.values.get(key);
            let bv = b.values.get(key);
            let mut ord = value_order(av, bv);
            if *desc {
                ord = ord.reverse();
            }
            if ord != Ordering::Equal {
                return ord;
            }
        }
        a.row_key.cmp(&b.row_key)
    });
    slice_rows(&mut joined, stmt.offset, stmt.limit);
    let mut out_rows = Vec::new();
    for r in joined {
        let mut row = Vec::new();
        for (_, key) in &projections {
            row.push(r.values.get(key).cloned().unwrap_or(SqlValue::Null));
        }
        out_rows.push(row);
    }
    Ok(ExecResult::Rows(QueryResult {
        columns,
        rows: out_rows,
    }))
}

fn exec_select(db: &mut Database, stmt: &SelectStmt) -> Result<ExecResult, Err> {
    let mut known_seq = stmt.known_seq;
    if let Some(snap) = &stmt.snapshot {
        let seq = db
            .snapshot_seq(snap)
            .ok_or_else(|| semantic(format!("unknown snapshot '{snap}'")))?;
        if known_seq.is_some() {
            return Err(semantic(
                "AS OF SNAPSHOT cannot be combined with AS KNOWN SEQ",
            ));
        }
        known_seq = Some(seq);
    }
    if let Some(join) = &stmt.join {
        return exec_join_select(db, stmt, join, known_seq);
    }
    let schema = db
        .catalog()
        .get(&stmt.table)
        .ok_or_else(|| semantic(format!("unknown table '{}'", stmt.table)))?
        .clone();
    for group in &stmt.filter {
        for p in group {
            col_lookup(&schema, &p.column)?;
        }
    }
    for o in &stmt.order {
        col_lookup(&schema, &o.column)?;
    }
    let rows = collect_rows(db, &schema, stmt.as_of, known_seq, &stmt.filter)?;
    let mut filtered = Vec::new();
    for r in rows {
        if matches_filter(&r, &stmt.filter, &schema)? {
            filtered.push(r);
        }
    }
    let history_items: Vec<&SelectItem> = stmt
        .items
        .iter()
        .filter(|i| matches!(i, SelectItem::History(_)))
        .collect();
    if !history_items.is_empty() {
        if stmt.items.len() != 1 {
            return Err(semantic("HISTORY must be the only select item"));
        }
        if stmt.as_of.is_some() {
            return Err(semantic("HISTORY cannot be combined with AS OF"));
        }
        let SelectItem::History(colname) = history_items[0] else {
            unreachable!()
        };
        let cdef = col_lookup(&schema, colname)?;
        let pkc = pk_col(&schema)?;
        let pk_filter = stmt
            .filter
            .iter()
            .flatten()
            .find(|p| p.column == pkc.name && matches!(p.op, CmpOp::Eq))
            .ok_or_else(|| semantic("HISTORY requires WHERE <primary key> = <literal>"))?;
        let pk_val = lit_to_value(pkc, &pk_filter.value)?;
        let row_key = pk_row_key(pkc, &pk_val, schema.key_encoding)?;
        let versions = db.history(
            &stmt.table,
            &row_key,
            &cdef.family,
            cdef.name.as_bytes(),
            known_seq,
        )?;
        let mut rows = Vec::new();
        for v in versions {
            let val = match &v.value {
                None => SqlValue::Null,
                Some(bytes) => bytes_to_value(cdef, bytes)?,
            };
            rows.push(vec![
                SqlValue::Int(v.ts as i64),
                SqlValue::Int(v.seq as i64),
                val,
            ]);
        }
        slice_rows(&mut rows, stmt.offset, stmt.limit);
        return Ok(ExecResult::Rows(QueryResult {
            columns: vec!["ts".into(), "seq".into(), "value".into()],
            rows,
        }));
    }
    if !stmt.group_by.is_empty() {
        return exec_group_select(&schema, stmt, &filtered);
    }
    let agg_items: Vec<&SelectItem> = stmt
        .items
        .iter()
        .filter(|i| matches!(i, SelectItem::Aggregate(_, _)))
        .collect();
    let has_plain = stmt
        .items
        .iter()
        .any(|i| !matches!(i, SelectItem::Aggregate(_, _)));
    if !agg_items.is_empty() && has_plain {
        return Err(semantic("aggregates cannot be mixed with plain columns"));
    }
    if !agg_items.is_empty() {
        if !stmt.order.is_empty() {
            return Err(semantic("ORDER BY is not supported with aggregates"));
        }
        let mut cols = Vec::new();
        let mut row = Vec::new();
        for item in &stmt.items {
            if let SelectItem::Aggregate(f, arg) = item {
                match f {
                    AggFn::Count => {
                        cols.push("COUNT(*)".into());
                        row.push(SqlValue::Int(filtered.len() as i64));
                    }
                    AggFn::Sum | AggFn::Min | AggFn::Max => {
                        let colname = arg
                            .as_deref()
                            .ok_or_else(|| semantic("aggregate requires a column"))?;
                        let cdef = col_lookup(&schema, colname)?;
                        cols.push(format!(
                            "{}({})",
                            match f {
                                AggFn::Sum => "SUM",
                                AggFn::Min => "MIN",
                                AggFn::Max => "MAX",
                                AggFn::Count => unreachable!(),
                            },
                            colname
                        ));
                        let vals: Vec<SqlValue> = filtered
                            .iter()
                            .filter_map(|r| r.values.get(colname).cloned())
                            .filter(|v| !matches!(v, SqlValue::Null))
                            .collect();
                        let val = match f {
                            AggFn::Min => vals
                                .iter()
                                .min_by(|a, b| value_order(Some(a), Some(b)))
                                .cloned()
                                .unwrap_or(SqlValue::Null),
                            AggFn::Max => vals
                                .iter()
                                .max_by(|a, b| value_order(Some(a), Some(b)))
                                .cloned()
                                .unwrap_or(SqlValue::Null),
                            AggFn::Sum => match cdef.col_type {
                                ColumnType::Int => {
                                    let mut sum: i64 = 0;
                                    for v in vals {
                                        let SqlValue::Int(x) = v else {
                                            return Err(Err::new(
                                                ErrCode::TypeMismatch,
                                                "SUM type mismatch",
                                            ));
                                        };
                                        sum = sum.checked_add(x).ok_or_else(|| {
                                            Err::new(ErrCode::Range, "SUM overflow")
                                        })?;
                                    }
                                    SqlValue::Int(sum)
                                }
                                ColumnType::Float => {
                                    let mut sum = 0.0f64;
                                    for v in vals {
                                        let SqlValue::Float(x) = v else {
                                            return Err(Err::new(
                                                ErrCode::TypeMismatch,
                                                "SUM type mismatch",
                                            ));
                                        };
                                        sum += x;
                                    }
                                    SqlValue::Float(sum)
                                }
                                _ => {
                                    return Err(Err::new(
                                        ErrCode::TypeMismatch,
                                        "SUM requires INT or FLOAT",
                                    ));
                                }
                            },
                            AggFn::Count => unreachable!(),
                        };
                        row.push(val);
                    }
                }
            }
        }
        let mut rows = vec![row];
        slice_rows(&mut rows, stmt.offset, stmt.limit);
        return Ok(ExecResult::Rows(QueryResult {
            columns: cols,
            rows,
        }));
    }
    let mut cols = Vec::new();
    let mut projections: Vec<SelectItem> = Vec::new();
    for item in &stmt.items {
        match item {
            SelectItem::Star => {
                for c in &schema.columns {
                    cols.push(c.name.clone());
                    projections.push(SelectItem::Column(c.name.clone()));
                }
            }
            SelectItem::Column(c) => {
                col_lookup(&schema, c)?;
                cols.push(c.clone());
                projections.push(SelectItem::Column(c.clone()));
            }
            SelectItem::Aggregate(_, _) | SelectItem::History(_) => unreachable!(),
        }
    }
    for o in &stmt.order {
        col_lookup(&schema, &o.column)?;
    }
    filtered.sort_by(|a, b| {
        for o in &stmt.order {
            let av = a.values.get(&o.column);
            let bv = b.values.get(&o.column);
            let mut ord = value_order(av, bv);
            if o.desc {
                ord = ord.reverse();
            }
            if ord != Ordering::Equal {
                return ord;
            }
        }
        a.row_key.cmp(&b.row_key)
    });
    slice_rows(&mut filtered, stmt.offset, stmt.limit);
    let mut out_rows = Vec::new();
    for r in filtered {
        let mut row = Vec::new();
        for p in &projections {
            if let SelectItem::Column(c) = p {
                row.push(r.values.get(c).cloned().unwrap_or(SqlValue::Null));
            }
        }
        out_rows.push(row);
    }
    Ok(ExecResult::Rows(QueryResult {
        columns: cols,
        rows: out_rows,
    }))
}

fn exec_update(
    db: &mut Database,
    table: &str,
    set: &[(String, Literal)],
    filter: &Filter,
) -> Result<ExecResult, Err> {
    let schema = db
        .catalog()
        .get(table)
        .ok_or_else(|| semantic(format!("unknown table '{table}'")))?
        .clone();
    let pkc = pk_col(&schema)?;
    let mut assignments = Vec::new();
    let mut updated_cols = BTreeMap::new();
    for (name, lit) in set {
        if name == &pkc.name {
            return Err(semantic("cannot update primary key column"));
        }
        if updated_cols.insert(name.clone(), ()).is_some() {
            return Err(semantic(format!("duplicate assignment to column '{name}'")));
        }
        let cdef = col_lookup(&schema, name)?.clone();
        let val = lit_to_value(&cdef, lit)?;
        assignments.push((cdef, val));
    }
    for group in filter {
        for p in group {
            col_lookup(&schema, &p.column)?;
        }
    }
    let rows = collect_rows(db, &schema, None, None, filter)?;
    let mut matched = Vec::new();
    for r in rows {
        if matches_filter(&r, filter, &schema)? {
            matched.push(r);
        }
    }
    let now = db.now_micros();
    let mut ops = Vec::new();
    for r in &matched {
        for (cdef, val) in &assignments {
            let hist = db.history(table, &r.row_key, &cdef.family, cdef.name.as_bytes(), None)?;
            let max_ts = hist.iter().map(|v| v.ts).max().unwrap_or(0);
            let ts = now.max(max_ts);
            if matches!(val, SqlValue::Null) {
                ops.push(WriteOp::Delete {
                    table: table.to_string(),
                    row_key: r.row_key.clone(),
                    family: cdef.family.clone(),
                    qualifier: cdef.name.as_bytes().to_vec(),
                    ts: Some(ts),
                });
            } else {
                ops.push(WriteOp::Put {
                    table: table.to_string(),
                    row_key: r.row_key.clone(),
                    family: cdef.family.clone(),
                    qualifier: cdef.name.as_bytes().to_vec(),
                    ts: Some(ts),
                    value: value_to_bytes(cdef, val)?,
                });
            }
        }
    }
    db.write_batch(ops)?;
    Ok(ExecResult::Affected {
        rows: matched.len() as u64,
    })
}

fn exec_delete(db: &mut Database, table: &str, filter: &Filter) -> Result<ExecResult, Err> {
    let schema = db
        .catalog()
        .get(table)
        .ok_or_else(|| semantic(format!("unknown table '{table}'")))?
        .clone();
    for group in filter {
        for p in group {
            col_lookup(&schema, &p.column)?;
        }
    }
    let rows = collect_rows(db, &schema, None, None, filter)?;
    let mut matched = Vec::new();
    for r in rows {
        if matches_filter(&r, filter, &schema)? {
            matched.push(r);
        }
    }
    let mut ops = Vec::new();
    for r in &matched {
        for c in &schema.columns {
            if r.values.contains_key(&c.name) {
                ops.push(WriteOp::Delete {
                    table: table.to_string(),
                    row_key: r.row_key.clone(),
                    family: c.family.clone(),
                    qualifier: c.name.as_bytes().to_vec(),
                    ts: None,
                });
            }
        }
    }
    db.write_batch(ops)?;
    Ok(ExecResult::Affected {
        rows: matched.len() as u64,
    })
}

fn format_sql_param(v: &SqlValue) -> Result<String, Err> {
    match v {
        SqlValue::Null => Ok("NULL".into()),
        SqlValue::Int(x) => Ok(x.to_string()),
        SqlValue::Float(x) => {
            if !x.is_finite() {
                return Err(Err::new(
                    ErrCode::TypeMismatch,
                    "non-finite FLOAT parameter",
                ));
            }
            let mut s = format!("{x}");
            if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                s.push_str(".0");
            }
            Ok(s)
        }
        SqlValue::Text(s) => Ok(format!("'{}'", s.replace('\'', "''"))),
        SqlValue::Blob(b) => {
            let mut out = String::with_capacity(3 + b.len() * 2);
            out.push_str("X'");
            for x in b {
                out.push_str(&format!("{x:02X}"));
            }
            out.push('\'');
            Ok(out)
        }
    }
}

/// Substitute `?` placeholders outside string literals and `--` comments with
/// safely rendered SQL literals. Placeholders are positional and 1:1 with
/// `params`; a count mismatch returns `InvalidArg`.
pub fn bind_params(sql: &str, params: &[SqlValue]) -> Result<String, Err> {
    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    let mut in_quote = false;
    let mut idx = 0usize;
    while let Some(c) = chars.next() {
        if in_quote {
            out.push(c);
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    out.push(chars.next().unwrap());
                } else {
                    in_quote = false;
                }
            }
            continue;
        }
        if c == '\'' {
            in_quote = true;
            out.push(c);
            continue;
        }
        if c == '-' && chars.peek() == Some(&'-') {
            out.push(c);
            out.push(chars.next().unwrap());
            for x in chars.by_ref() {
                out.push(x);
                if x == '\n' {
                    break;
                }
            }
            continue;
        }
        if c == '?' {
            let param = params
                .get(idx)
                .ok_or_else(|| Err::new(ErrCode::InvalidArg, "too few SQL parameters provided"))?;
            idx += 1;
            out.push_str(&format_sql_param(param)?);
        } else {
            out.push(c);
        }
    }
    if idx != params.len() {
        return Err(Err::new(
            ErrCode::InvalidArg,
            "too many SQL parameters provided",
        ));
    }
    Ok(out)
}

pub fn execute_params(
    db: &mut Database,
    sql: &str,
    params: &[SqlValue],
) -> Result<ExecResult, Err> {
    let bound = bind_params(sql, params)?;
    execute(db, &bound)
}
pub fn execute(db: &mut Database, sql: &str) -> Result<ExecResult, Err> {
    let mut parser = Parser::new(sql)?;
    let stmt = parser.parse_statement()?;
    match stmt {
        Statement::CreateTable {
            schema,
            if_not_exists,
        } => {
            if db.in_transaction() {
                return Err(semantic("DDL is not allowed inside a transaction"));
            }
            if if_not_exists && db.catalog().get(&schema.name).is_some() {
                Ok(ExecResult::Affected { rows: 0 })
            } else {
                exec_create(db, schema)
            }
        }
        Statement::DropTable { name, if_exists } => {
            if db.in_transaction() {
                return Err(semantic("DDL is not allowed inside a transaction"));
            }
            if if_exists && db.catalog().get(&name).is_none() {
                Ok(ExecResult::Affected { rows: 0 })
            } else {
                db.drop_table(&name)?;
                Ok(ExecResult::Affected { rows: 0 })
            }
        }
        Statement::CreateSnapshot(name) => {
            if db.in_transaction() {
                return Err(semantic("DDL is not allowed inside a transaction"));
            }
            db.create_snapshot(&name)?;
            Ok(ExecResult::Affected { rows: 0 })
        }
        Statement::DropSnapshot(name) => {
            if db.in_transaction() {
                return Err(semantic("DDL is not allowed inside a transaction"));
            }
            db.drop_snapshot(&name)?;
            Ok(ExecResult::Affected { rows: 0 })
        }
        Statement::CreateIndex {
            name,
            table,
            column,
            if_not_exists,
        } => {
            if db.in_transaction() {
                return Err(semantic("DDL is not allowed inside a transaction"));
            }
            let exists = db
                .catalog()
                .get(&table)
                .is_some_and(|s| s.indexes.contains_key(&name));
            if if_not_exists && exists {
                Ok(ExecResult::Affected { rows: 0 })
            } else {
                db.create_index(&table, &name, &column)?;
                Ok(ExecResult::Affected { rows: 0 })
            }
        }
        Statement::DropIndex {
            name,
            table,
            if_exists,
        } => {
            if db.in_transaction() {
                return Err(semantic("DDL is not allowed inside a transaction"));
            }
            let exists = db
                .catalog()
                .get(&table)
                .is_some_and(|s| s.indexes.contains_key(&name));
            if if_exists && !exists {
                Ok(ExecResult::Affected { rows: 0 })
            } else {
                db.drop_index(&table, &name)?;
                Ok(ExecResult::Affected { rows: 0 })
            }
        }
        Statement::Insert {
            table,
            columns,
            rows,
        } => exec_insert(db, &table, &columns, &rows),
        Statement::Select(stmt) => exec_select(db, &stmt),
        Statement::Update { table, set, filter } => exec_update(db, &table, &set, &filter),
        Statement::Delete { table, filter } => exec_delete(db, &table, &filter),
        Statement::AlterAddColumn { table, column } => {
            if db.in_transaction() {
                return Err(semantic("DDL is not allowed inside a transaction"));
            }
            db.alter_add_column(&table, column)?;
            Ok(ExecResult::Affected { rows: 0 })
        }
        Statement::AlterDropColumn { table, column } => {
            if db.in_transaction() {
                return Err(semantic("DDL is not allowed inside a transaction"));
            }
            db.alter_drop_column(&table, &column)?;
            Ok(ExecResult::Affected { rows: 0 })
        }
        Statement::Begin => {
            db.begin_transaction()?;
            Ok(ExecResult::Affected { rows: 0 })
        }
        Statement::Commit => {
            db.commit_transaction()?;
            Ok(ExecResult::Affected { rows: 0 })
        }
        Statement::Rollback => {
            db.rollback_transaction()?;
            Ok(ExecResult::Affected { rows: 0 })
        }
        Statement::Savepoint(name) => {
            db.savepoint(&name)?;
            Ok(ExecResult::Affected { rows: 0 })
        }
        Statement::RollbackToSavepoint(name) => {
            db.rollback_to_savepoint(&name)?;
            Ok(ExecResult::Affected { rows: 0 })
        }
        Statement::ReleaseSavepoint(name) => {
            db.release_savepoint(&name)?;
            Ok(ExecResult::Affected { rows: 0 })
        }
    }
}

pub fn split_statements(sql: &str) -> Result<Vec<String>, Err> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = sql.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        if in_quote {
            cur.push(c);
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    cur.push(chars.next().unwrap());
                } else {
                    in_quote = false;
                }
            }
            continue;
        }
        if c == '-' && chars.peek() == Some(&'-') {
            chars.next();
            for x in chars.by_ref() {
                if x == '\n' {
                    cur.push('\n');
                    break;
                }
            }
            continue;
        }
        match c {
            '\'' => {
                in_quote = true;
                cur.push(c);
            }
            ';' => {
                if !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                }
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if in_quote {
        return Err(syntax("unterminated string literal"));
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    Ok(out)
}
