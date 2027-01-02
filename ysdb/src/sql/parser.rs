use super::*;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    Blob(Vec<u8>),
    Sym(char),
    Op(String),
    Star,
    Eof,
}

struct Lexer {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    col: usize,
}

impl Lexer {
    pub(super) fn new(sql: &str) -> Self {
        Self {
            chars: sql.chars().collect(),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, n: usize) -> Option<char> {
        self.chars.get(self.pos + n).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.bump();
            } else if c == '-' && self.peek_at(1) == Some('-') {
                while let Some(x) = self.bump() {
                    if x == '\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn tokenize(mut self) -> Result<Vec<Tok>, Err> {
        let mut out = Vec::new();
        loop {
            self.skip_ws();
            let Some(c) = self.peek() else {
                out.push(Tok::Eof);
                return Ok(out);
            };
            let line = self.line;
            let col = self.col;
            if c == '\'' {
                self.bump();
                let mut s = String::new();
                loop {
                    let Some(x) = self.bump() else {
                        return Err(syntax(format!(
                            "SQL syntax error at {line}:{col}: unterminated string"
                        )));
                    };
                    if x == '\'' {
                        if self.peek() == Some('\'') {
                            self.bump();
                            s.push('\'');
                            continue;
                        }
                        break;
                    }
                    s.push(x);
                }
                out.push(Tok::Str(s));
                continue;
            }
            if (c == 'x' || c == 'X') && self.peek_at(1) == Some('\'') {
                self.bump();
                self.bump();
                let mut hex = String::new();
                loop {
                    let Some(x) = self.bump() else {
                        return Err(syntax(format!(
                            "SQL syntax error at {line}:{col}: unterminated blob"
                        )));
                    };
                    if x == '\'' {
                        break;
                    }
                    hex.push(x);
                }
                if !hex.len().is_multiple_of(2) {
                    return Err(syntax(format!(
                        "SQL syntax error at {line}:{col}: blob hex must be even length"
                    )));
                }
                let mut bytes = Vec::with_capacity(hex.len() / 2);
                let chars: Vec<char> = hex.chars().collect();
                for pair in chars.chunks(2) {
                    let h = pair[0].to_digit(16).ok_or_else(|| {
                        syntax(format!("SQL syntax error at {line}:{col}: bad blob hex"))
                    })?;
                    let l = pair[1].to_digit(16).ok_or_else(|| {
                        syntax(format!("SQL syntax error at {line}:{col}: bad blob hex"))
                    })?;
                    bytes.push(((h << 4) | l) as u8);
                }
                out.push(Tok::Blob(bytes));
                continue;
            }
            if c.is_ascii_digit()
                || ((c == '-' || c == '+') && self.peek_at(1).is_some_and(|d| d.is_ascii_digit()))
            {
                let mut s = String::new();
                if c == '-' || c == '+' {
                    s.push(self.bump().unwrap());
                }
                let mut is_float = false;
                while let Some(d) = self.peek() {
                    if d.is_ascii_digit() {
                        s.push(self.bump().unwrap());
                    } else {
                        break;
                    }
                }
                if self.peek() == Some('.') {
                    is_float = true;
                    s.push(self.bump().unwrap());
                    while let Some(d) = self.peek() {
                        if d.is_ascii_digit() {
                            s.push(self.bump().unwrap());
                        } else {
                            break;
                        }
                    }
                }
                if is_float {
                    let v = s.parse::<f64>().map_err(|_| {
                        syntax(format!("SQL syntax error at {line}:{col}: bad float"))
                    })?;
                    out.push(Tok::Float(v));
                } else {
                    let v = s.parse::<i64>().map_err(|_| {
                        syntax(format!("SQL syntax error at {line}:{col}: bad integer"))
                    })?;
                    out.push(Tok::Int(v));
                }
                continue;
            }
            if c.is_alphabetic() || c == '_' {
                let mut s = String::new();
                while let Some(d) = self.peek() {
                    if d.is_alphanumeric() || d == '_' {
                        s.push(self.bump().unwrap());
                    } else {
                        break;
                    }
                }
                out.push(Tok::Ident(s));
                continue;
            }
            self.bump();
            match c {
                '(' | ')' | ',' | ';' | '.' => out.push(Tok::Sym(c)),
                '*' => out.push(Tok::Star),
                '=' => out.push(Tok::Op("=".into())),
                '!' if self.peek() == Some('=') => {
                    self.bump();
                    out.push(Tok::Op("!=".into()));
                }
                '<' => {
                    if self.peek() == Some('=') {
                        self.bump();
                        out.push(Tok::Op("<=".into()));
                    } else if self.peek() == Some('>') {
                        self.bump();
                        out.push(Tok::Op("!=".into()));
                    } else {
                        out.push(Tok::Op("<".into()));
                    }
                }
                '>' => {
                    if self.peek() == Some('=') {
                        self.bump();
                        out.push(Tok::Op(">=".into()));
                    } else {
                        out.push(Tok::Op(">".into()));
                    }
                }
                other => {
                    return Err(syntax(format!(
                        "SQL syntax error at {line}:{col}: unexpected character '{other}'"
                    )));
                }
            }
        }
    }
}

pub(super) struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    pub(super) fn new(sql: &str) -> Result<Self, Err> {
        Ok(Self {
            toks: Lexer::new(sql).tokenize()?,
            pos: 0,
        })
    }

    fn peek(&self) -> &Tok {
        self.toks.get(self.pos).unwrap_or(&Tok::Eof)
    }

    fn bump(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.pos < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s.eq_ignore_ascii_case(kw))
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.is_kw(kw) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_kw(&mut self, kw: &str) -> Result<(), Err> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            Err(syntax(format!(
                "SQL syntax error: expected {kw}, got {:?}",
                self.peek()
            )))
        }
    }

    fn expect_sym(&mut self, c: char) -> Result<(), Err> {
        match self.bump() {
            Tok::Sym(x) if x == c => Ok(()),
            other => Err(syntax(format!(
                "SQL syntax error: expected '{c}', got {other:?}"
            ))),
        }
    }

    fn expect_ident(&mut self) -> Result<String, Err> {
        match self.bump() {
            Tok::Ident(s) => Ok(s),
            other => Err(syntax(format!(
                "SQL syntax error: expected identifier, got {other:?}"
            ))),
        }
    }

    fn parse_literal(&mut self) -> Result<Literal, Err> {
        match self.bump() {
            Tok::Int(v) => Ok(Literal::Int(v)),
            Tok::Float(v) => Ok(Literal::Float(v)),
            Tok::Str(v) => Ok(Literal::Text(v)),
            Tok::Blob(v) => Ok(Literal::Blob(v)),
            Tok::Ident(s) if s.eq_ignore_ascii_case("NULL") => Ok(Literal::Null),
            other => Err(syntax(format!(
                "SQL syntax error: expected literal, got {other:?}"
            ))),
        }
    }

    fn parse_col_ref(&mut self) -> Result<String, Err> {
        let mut name = self.expect_ident()?;
        while matches!(self.peek(), Tok::Sym('.')) {
            self.bump();
            let part = self.expect_ident()?;
            name.push('.');
            name.push_str(&part);
        }
        Ok(name)
    }
    fn parse_ops(&mut self) -> Result<Filter, Err> {
        let mut or_groups: Filter = Vec::new();
        loop {
            let mut and_terms: Vec<Vec<Vec<Pred>>> = Vec::new();
            loop {
                if self.is_kw("ORDER")
                    || self.is_kw("LIMIT")
                    || self.is_kw("GROUP")
                    || self.is_kw("HAVING")
                    || self.is_kw("OR")
                    || matches!(self.peek(), Tok::Eof | Tok::Sym(';'))
                {
                    break;
                }
                let column = self.parse_col_ref()?;
                if self.eat_kw("IN") {
                    self.expect_sym('(')?;
                    let mut lits = Vec::new();
                    loop {
                        lits.push(self.parse_literal()?);
                        if matches!(self.peek(), Tok::Sym(',')) {
                            self.bump();
                            continue;
                        }
                        self.expect_sym(')')?;
                        break;
                    }
                    if lits.is_empty() {
                        return Err(semantic("IN list cannot be empty"));
                    }
                    let alts: Vec<Vec<Pred>> = lits
                        .into_iter()
                        .map(|value| {
                            vec![Pred {
                                column: column.clone(),
                                op: CmpOp::Eq,
                                value,
                            }]
                        })
                        .collect();
                    and_terms.push(alts);
                } else if self.eat_kw("LIKE") {
                    let value = self.parse_literal()?;
                    and_terms.push(vec![vec![Pred {
                        column,
                        op: CmpOp::Like,
                        value,
                    }]]);
                } else if self.eat_kw("IS") {
                    let not = self.eat_kw("NOT");
                    self.expect_kw("NULL")?;
                    and_terms.push(vec![vec![Pred {
                        column,
                        op: if not { CmpOp::IsNotNull } else { CmpOp::IsNull },
                        value: Literal::Null,
                    }]]);
                } else if self.eat_kw("BETWEEN") {
                    let low = self.parse_literal()?;
                    self.expect_kw("AND")?;
                    let high = self.parse_literal()?;
                    and_terms.push(vec![vec![
                        Pred {
                            column: column.clone(),
                            op: CmpOp::Ge,
                            value: low,
                        },
                        Pred {
                            column,
                            op: CmpOp::Le,
                            value: high,
                        },
                    ]]);
                } else {
                    let op = match self.bump() {
                        Tok::Op(s) => match s.as_str() {
                            "=" => CmpOp::Eq,
                            "!=" => CmpOp::Ne,
                            "<" => CmpOp::Lt,
                            "<=" => CmpOp::Le,
                            ">" => CmpOp::Gt,
                            ">=" => CmpOp::Ge,
                            other => {
                                return Err(syntax(format!(
                                    "SQL syntax error: bad operator {other}"
                                )));
                            }
                        },
                        other => {
                            return Err(syntax(format!(
                                "SQL syntax error: expected operator, got {other:?}"
                            )));
                        }
                    };
                    let value = self.parse_literal()?;
                    and_terms.push(vec![vec![Pred { column, op, value }]]);
                }
                if self.eat_kw("AND") {
                    if self.is_kw("ORDER")
                        || self.is_kw("LIMIT")
                        || self.is_kw("GROUP")
                        || self.is_kw("HAVING")
                        || self.is_kw("OR")
                        || matches!(self.peek(), Tok::Eof | Tok::Sym(';'))
                    {
                        return Err(syntax("SQL syntax error: dangling AND in WHERE"));
                    }
                    continue;
                }
                break;
            }
            if and_terms.is_empty() {
                break;
            }
            let mut expanded: Filter = vec![Vec::new()];
            for alts in and_terms {
                let mut next = Vec::new();
                for base in &expanded {
                    for alt in &alts {
                        let mut g = base.clone();
                        g.extend(alt.iter().cloned());
                        next.push(g);
                        if next.len() > 1024 {
                            return Err(semantic("WHERE expands to too many OR clauses"));
                        }
                    }
                }
                expanded = next;
            }
            or_groups.extend(expanded);
            if self.eat_kw("OR") {
                continue;
            }
            break;
        }
        Ok(or_groups)
    }

    fn parse_create(&mut self) -> Result<Statement, Err> {
        self.expect_kw("TABLE")?;
        let mut if_not_exists = false;
        if self.eat_kw("IF") {
            self.expect_kw("NOT")?;
            self.expect_kw("EXISTS")?;
            if_not_exists = true;
        }
        let name = self.expect_ident()?;
        self.expect_sym('(')?;
        let mut columns = Vec::new();
        let mut pk: Option<String> = None;
        let mut families = BTreeMap::new();
        loop {
            if self.eat_kw("PRIMARY") {
                self.expect_kw("KEY")?;
                self.expect_sym('(')?;
                let col = self.expect_ident()?;
                self.expect_sym(')')?;
                pk = Some(col);
            } else {
                let col_name = self.expect_ident()?;
                let ctype = match self.bump() {
                    Tok::Ident(s) => match s.to_ascii_uppercase().as_str() {
                        "INT" => ColumnType::Int,
                        "FLOAT" => ColumnType::Float,
                        "TEXT" => ColumnType::Text,
                        "BLOB" => ColumnType::Blob,
                        other => return Err(semantic(format!("unknown column type {other}"))),
                    },
                    other => return Err(syntax(format!("expected column type, got {other:?}"))),
                };
                let family = if self.eat_kw("FAMILY") {
                    self.expect_ident()?
                } else {
                    "cf_default".to_string()
                };
                let mut is_pk = false;
                if self.eat_kw("PRIMARY") {
                    self.expect_kw("KEY")?;
                    is_pk = true;
                }
                if is_pk {
                    if pk.is_some() {
                        return Err(semantic("duplicate PRIMARY KEY"));
                    }
                    pk = Some(col_name.clone());
                }
                if columns.iter().any(|c: &ColumnDef| c.name == col_name) {
                    return Err(semantic(format!("duplicate column '{col_name}'")));
                }
                families.entry(family.clone()).or_insert(0);
                columns.push(ColumnDef {
                    name: col_name,
                    col_type: ctype,
                    family,
                });
            }
            if matches!(self.peek(), Tok::Sym(',')) {
                self.bump();
                continue;
            }
            self.expect_sym(')')?;
            break;
        }
        let mut ttl = None;
        let mut versions = 3u32;
        if self.eat_kw("WITH") {
            self.expect_sym('(')?;
            loop {
                let opt = self.expect_ident()?.to_ascii_lowercase();
                match self.bump() {
                    Tok::Op(s) if s == "=" => {}
                    other => return Err(syntax(format!("expected '=', got {other:?}"))),
                }
                match opt.as_str() {
                    "ttl" => {
                        let lit = self.parse_literal()?;
                        ttl = Some(match lit {
                            Literal::Text(s) => parse_duration(&s)?,
                            _ => return Err(semantic("ttl must be a duration string")),
                        });
                    }
                    "versions" => {
                        let lit = self.parse_literal()?;
                        let Literal::Int(v) = lit else {
                            return Err(semantic("versions must be an integer"));
                        };
                        if v <= 0 || v > u32::MAX as i64 {
                            return Err(semantic("versions out of range"));
                        }
                        versions = v as u32;
                    }
                    other => return Err(semantic(format!("unknown WITH option {other}"))),
                }
                if matches!(self.peek(), Tok::Sym(',')) {
                    self.bump();
                    continue;
                }
                self.expect_sym(')')?;
                break;
            }
        }
        if self.eat_kw("UNIQUE") || self.is_kw("ORDER") {
            return Err(semantic("unsupported CREATE TABLE clause"));
        }
        let pk = pk.ok_or_else(|| semantic("table requires a PRIMARY KEY"))?;
        let Some(pk_col) = columns.iter().find(|c| c.name == pk) else {
            return Err(semantic(format!("primary key column '{pk}' not defined")));
        };
        if !matches!(pk_col.col_type, ColumnType::Int | ColumnType::Text) {
            return Err(semantic("primary key must be INT or TEXT"));
        }
        for (i, fam) in families.values_mut().enumerate() {
            *fam = (i + 1) as u32;
        }
        let schema = TableSchema {
            name,
            primary_key: Some(pk),
            columns,
            families,
            ttl,
            versions,
            indexes: BTreeMap::new(),
            key_encoding: KeyEncoding::SignedOrder,
        };
        Ok(Statement::CreateTable {
            schema,
            if_not_exists,
        })
    }

    fn parse_option_temporal(&mut self, stmt: &mut SelectStmt) -> Result<bool, Err> {
        if self.eat_kw("AS") {
            if self.eat_kw("OF") {
                if self.eat_kw("SNAPSHOT") {
                    stmt.snapshot = Some(self.expect_ident()?);
                    return Ok(true);
                }
                self.expect_kw("TIMESTAMP")?;
                let lit = self.parse_literal()?;
                let Literal::Text(s) = lit else {
                    return Err(syntax("AS OF TIMESTAMP expects a string literal"));
                };
                stmt.as_of = Some(parse_timestamp(&s)?);
                return Ok(true);
            }
            if self.eat_kw("KNOWN") {
                self.expect_kw("SEQ")?;
                let lit = self.parse_literal()?;
                let Literal::Int(v) = lit else {
                    return Err(syntax("AS KNOWN SEQ expects an integer"));
                };
                if v < 0 {
                    return Err(semantic("seq must be non-negative"));
                }
                stmt.known_seq = Some(v as u64);
                return Ok(true);
            }
            return Err(semantic("unsupported AS clause"));
        }
        Ok(false)
    }

    fn parse_select(&mut self) -> Result<Statement, Err> {
        let mut items = Vec::new();
        loop {
            if matches!(self.peek(), Tok::Star) {
                self.bump();
                items.push(SelectItem::Star);
            } else {
                match self.peek().clone() {
                    Tok::Ident(s)
                        if s.eq_ignore_ascii_case("HISTORY")
                            && matches!(self.toks.get(self.pos + 1), Some(Tok::Sym('('))) =>
                    {
                        self.bump();
                        self.expect_sym('(')?;
                        let col = self.parse_col_ref()?;
                        self.expect_sym(')')?;
                        items.push(SelectItem::History(col));
                    }
                    Tok::Ident(s)
                        if matches!(
                            s.to_ascii_uppercase().as_str(),
                            "COUNT" | "SUM" | "MIN" | "MAX"
                        ) && matches!(self.toks.get(self.pos + 1), Some(Tok::Sym('('))) =>
                    {
                        self.bump();
                        self.expect_sym('(')?;
                        let arg = if matches!(self.peek(), Tok::Star) {
                            self.bump();
                            None
                        } else {
                            Some(self.parse_col_ref()?)
                        };
                        self.expect_sym(')')?;
                        let f = match s.to_ascii_uppercase().as_str() {
                            "COUNT" => AggFn::Count,
                            "SUM" => AggFn::Sum,
                            "MIN" => AggFn::Min,
                            _ => AggFn::Max,
                        };
                        if matches!(f, AggFn::Count) && arg.is_some() {
                            return Err(semantic("only COUNT(*) is supported"));
                        }
                        items.push(SelectItem::Aggregate(f, arg));
                    }
                    Tok::Ident(_) => items.push(SelectItem::Column(self.parse_col_ref()?)),
                    other => return Err(syntax(format!("expected select item, got {other:?}"))),
                }
            }
            if matches!(self.peek(), Tok::Sym(',')) {
                self.bump();
                continue;
            }
            break;
        }
        self.expect_kw("FROM")?;
        let table = self.expect_ident()?;
        let mut join = None;
        let join_kind = if self.eat_kw("INNER") {
            self.expect_kw("JOIN")?;
            Some(JoinKind::Inner)
        } else if self.eat_kw("LEFT") {
            let _ = self.eat_kw("OUTER");
            self.expect_kw("JOIN")?;
            Some(JoinKind::Left)
        } else if self.eat_kw("RIGHT") {
            let _ = self.eat_kw("OUTER");
            self.expect_kw("JOIN")?;
            Some(JoinKind::Right)
        } else if self.eat_kw("FULL") {
            let _ = self.eat_kw("OUTER");
            self.expect_kw("JOIN")?;
            Some(JoinKind::Full)
        } else if self.eat_kw("JOIN") {
            Some(JoinKind::Inner)
        } else {
            None
        };
        if let Some(kind) = join_kind {
            let join_table = self.expect_ident()?;
            self.expect_kw("ON")?;
            let left = self.parse_col_ref()?;
            match self.bump() {
                Tok::Op(s) if s == "=" => {}
                other => return Err(syntax(format!("expected '=' in JOIN ON, got {other:?}"))),
            }
            let right = self.parse_col_ref()?;
            join = Some(JoinSpec {
                kind,
                table: join_table,
                left,
                right,
            });
        }
        let mut stmt = SelectStmt {
            items,
            table,
            join,
            as_of: None,
            known_seq: None,
            snapshot: None,
            filter: Vec::new(),
            group_by: Vec::new(),
            having: Vec::new(),
            order: Vec::new(),
            limit: None,
            offset: None,
        };
        loop {
            if self.parse_option_temporal(&mut stmt)? {
                continue;
            }
            if self.eat_kw("WHERE") {
                stmt.filter = self.parse_ops()?;
                continue;
            }
            if self.eat_kw("GROUP") {
                self.expect_kw("BY")?;
                loop {
                    stmt.group_by.push(self.parse_col_ref()?);
                    if matches!(self.peek(), Tok::Sym(',')) {
                        self.bump();
                        continue;
                    }
                    break;
                }
                continue;
            }
            if self.eat_kw("HAVING") {
                loop {
                    let fname = self.expect_ident()?;
                    let agg = match fname.to_ascii_uppercase().as_str() {
                        "COUNT" => AggFn::Count,
                        "SUM" => AggFn::Sum,
                        "MIN" => AggFn::Min,
                        "MAX" => AggFn::Max,
                        other => {
                            return Err(semantic(format!("unsupported HAVING function {other}")));
                        }
                    };
                    self.expect_sym('(')?;
                    let arg = if matches!(self.peek(), Tok::Star) {
                        self.bump();
                        None
                    } else {
                        Some(self.parse_col_ref()?)
                    };
                    self.expect_sym(')')?;
                    if matches!(agg, AggFn::Count) && arg.is_some() {
                        return Err(semantic("only COUNT(*) is supported"));
                    }
                    let op = match self.bump() {
                        Tok::Op(s) => match s.as_str() {
                            "=" => CmpOp::Eq,
                            "!=" => CmpOp::Ne,
                            "<" => CmpOp::Lt,
                            "<=" => CmpOp::Le,
                            ">" => CmpOp::Gt,
                            ">=" => CmpOp::Ge,
                            other => {
                                return Err(syntax(format!(
                                    "SQL syntax error: bad operator {other}"
                                )));
                            }
                        },
                        other => {
                            return Err(syntax(format!(
                                "SQL syntax error: expected operator, got {other:?}"
                            )));
                        }
                    };
                    let value = self.parse_literal()?;
                    stmt.having.push(HavingCond {
                        agg,
                        arg,
                        op,
                        value,
                    });
                    if self.eat_kw("AND") {
                        continue;
                    }
                    break;
                }
                continue;
            }
            if self.eat_kw("ORDER") {
                self.expect_kw("BY")?;
                loop {
                    let column = self.parse_col_ref()?;
                    let desc = if self.eat_kw("DESC") {
                        true
                    } else {
                        let _ = self.eat_kw("ASC");
                        false
                    };
                    stmt.order.push(OrderSpec { column, desc });
                    if matches!(self.peek(), Tok::Sym(',')) {
                        self.bump();
                        continue;
                    }
                    break;
                }
                continue;
            }
            if self.eat_kw("LIMIT") {
                let lit = self.parse_literal()?;
                let Literal::Int(v) = lit else {
                    return Err(syntax("LIMIT expects an integer"));
                };
                if v < 0 {
                    return Err(semantic("LIMIT must be non-negative"));
                }
                stmt.limit = Some(v as u64);
                if self.eat_kw("OFFSET") {
                    let lit = self.parse_literal()?;
                    let Literal::Int(v) = lit else {
                        return Err(syntax("OFFSET expects an integer"));
                    };
                    if v < 0 {
                        return Err(semantic("OFFSET must be non-negative"));
                    }
                    stmt.offset = Some(v as u64);
                }
                continue;
            }
            if self.eat_kw("OFFSET") {
                let lit = self.parse_literal()?;
                let Literal::Int(v) = lit else {
                    return Err(syntax("OFFSET expects an integer"));
                };
                if v < 0 {
                    return Err(semantic("OFFSET must be non-negative"));
                }
                stmt.offset = Some(v as u64);
                continue;
            }
            break;
        }
        Ok(Statement::Select(stmt))
    }

    fn parse_insert(&mut self) -> Result<Statement, Err> {
        self.expect_kw("INTO")?;
        let table = self.expect_ident()?;
        let mut columns = Vec::new();
        if matches!(self.peek(), Tok::Sym('(')) {
            self.bump();
            loop {
                columns.push(self.expect_ident()?);
                if matches!(self.peek(), Tok::Sym(',')) {
                    self.bump();
                    continue;
                }
                self.expect_sym(')')?;
                break;
            }
        }
        self.expect_kw("VALUES")?;
        let mut rows = Vec::new();
        loop {
            self.expect_sym('(')?;
            let mut vals = Vec::new();
            loop {
                vals.push(self.parse_literal()?);
                if matches!(self.peek(), Tok::Sym(',')) {
                    self.bump();
                    continue;
                }
                self.expect_sym(')')?;
                break;
            }
            if !columns.is_empty() && vals.len() != columns.len() {
                return Err(semantic("VALUES count does not match column count"));
            }
            rows.push(vals);
            if matches!(self.peek(), Tok::Sym(',')) {
                self.bump();
                continue;
            }
            break;
        }
        Ok(Statement::Insert {
            table,
            columns,
            rows,
        })
    }

    fn parse_alter(&mut self) -> Result<Statement, Err> {
        self.expect_kw("TABLE")?;
        let table = self.expect_ident()?;
        if self.eat_kw("ADD") {
            let _ = self.eat_kw("COLUMN");
            let name = self.expect_ident()?;
            let col_type = match self.bump() {
                Tok::Ident(s) => match s.to_ascii_uppercase().as_str() {
                    "INT" => ColumnType::Int,
                    "FLOAT" => ColumnType::Float,
                    "TEXT" => ColumnType::Text,
                    "BLOB" => ColumnType::Blob,
                    other => return Err(semantic(format!("unknown column type {other}"))),
                },
                other => return Err(syntax(format!("expected column type, got {other:?}"))),
            };
            let family = if self.eat_kw("FAMILY") {
                self.expect_ident()?
            } else {
                "cf_default".to_string()
            };
            if self.eat_kw("PRIMARY") {
                return Err(semantic("ALTER TABLE ADD cannot declare PRIMARY KEY"));
            }
            Ok(Statement::AlterAddColumn {
                table,
                column: ColumnDef {
                    name,
                    col_type,
                    family,
                },
            })
        } else if self.eat_kw("DROP") {
            let _ = self.eat_kw("COLUMN");
            let column = self.expect_ident()?;
            Ok(Statement::AlterDropColumn { table, column })
        } else {
            Err(syntax("expected ADD or DROP in ALTER TABLE"))
        }
    }
    fn parse_update(&mut self) -> Result<Statement, Err> {
        let table = self.expect_ident()?;
        self.expect_kw("SET")?;
        let mut set = Vec::new();
        loop {
            let col = self.expect_ident()?;
            match self.bump() {
                Tok::Op(s) if s == "=" => {}
                other => return Err(syntax(format!("expected '=', got {other:?}"))),
            }
            let lit = self.parse_literal()?;
            set.push((col, lit));
            if matches!(self.peek(), Tok::Sym(',')) {
                self.bump();
                continue;
            }
            break;
        }
        let filter = if self.eat_kw("WHERE") {
            self.parse_ops()?
        } else {
            Vec::new()
        };
        Ok(Statement::Update { table, set, filter })
    }

    pub(super) fn parse_statement(&mut self) -> Result<Statement, Err> {
        let stmt = if self.eat_kw("CREATE") {
            if self.eat_kw("SNAPSHOT") {
                Statement::CreateSnapshot(self.expect_ident()?)
            } else if self.eat_kw("INDEX") {
                let mut if_not_exists = false;
                if self.eat_kw("IF") {
                    self.expect_kw("NOT")?;
                    self.expect_kw("EXISTS")?;
                    if_not_exists = true;
                }
                let name = self.expect_ident()?;
                self.expect_kw("ON")?;
                let table = self.expect_ident()?;
                self.expect_sym('(')?;
                let column = self.expect_ident()?;
                self.expect_sym(')')?;
                Statement::CreateIndex {
                    name,
                    table,
                    column,
                    if_not_exists,
                }
            } else {
                self.parse_create()?
            }
        } else if self.eat_kw("DROP") {
            if self.eat_kw("SNAPSHOT") {
                Statement::DropSnapshot(self.expect_ident()?)
            } else if self.eat_kw("INDEX") {
                let mut if_exists = false;
                if self.eat_kw("IF") {
                    self.expect_kw("EXISTS")?;
                    if_exists = true;
                }
                let name = self.expect_ident()?;
                self.expect_kw("ON")?;
                let table = self.expect_ident()?;
                Statement::DropIndex {
                    name,
                    table,
                    if_exists,
                }
            } else {
                self.expect_kw("TABLE")?;
                let mut if_exists = false;
                if self.eat_kw("IF") {
                    self.expect_kw("EXISTS")?;
                    if_exists = true;
                }
                Statement::DropTable {
                    name: self.expect_ident()?,
                    if_exists,
                }
            }
        } else if self.eat_kw("INSERT") {
            self.parse_insert()?
        } else if self.eat_kw("SELECT") {
            self.parse_select()?
        } else if self.eat_kw("UPDATE") {
            self.parse_update()?
        } else if self.eat_kw("DELETE") {
            self.expect_kw("FROM")?;
            let table = self.expect_ident()?;
            let filter = if self.eat_kw("WHERE") {
                self.parse_ops()?
            } else {
                Vec::new()
            };
            Statement::Delete { table, filter }
        } else if self.eat_kw("ALTER") {
            self.parse_alter()?
        } else if self.eat_kw("BEGIN") {
            let _ = self.eat_kw("TRANSACTION");
            Statement::Begin
        } else if self.eat_kw("COMMIT") {
            let _ = self.eat_kw("TRANSACTION");
            Statement::Commit
        } else if self.eat_kw("ROLLBACK") {
            if self.eat_kw("TO") {
                let _ = self.eat_kw("SAVEPOINT");
                Statement::RollbackToSavepoint(self.expect_ident()?)
            } else {
                let _ = self.eat_kw("TRANSACTION");
                Statement::Rollback
            }
        } else if self.eat_kw("SAVEPOINT") {
            Statement::Savepoint(self.expect_ident()?)
        } else if self.eat_kw("RELEASE") {
            let _ = self.eat_kw("SAVEPOINT");
            Statement::ReleaseSavepoint(self.expect_ident()?)
        } else {
            return Err(syntax(format!(
                "SQL syntax error: unexpected token {:?}",
                self.peek()
            )));
        };
        if matches!(self.peek(), Tok::Sym(';')) {
            self.bump();
        }
        if !matches!(self.peek(), Tok::Eof) {
            return Err(syntax(format!(
                "SQL syntax error: unexpected trailing token {:?}",
                self.peek()
            )));
        }
        Ok(stmt)
    }
}

fn parse_duration(s: &str) -> Result<u64, Err> {
    let s = s.trim();
    if s.is_empty() {
        return Err(semantic("empty duration"));
    }
    let unit = s.chars().last().unwrap();
    let mult = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86400,
        'w' => 604800,
        _ => return Err(semantic("duration needs suffix s/m/h/d/w")),
    };
    let num: u64 = s[..s.len() - 1]
        .parse()
        .map_err(|_| semantic("bad duration number"))?;
    num.checked_mul(mult)
        .ok_or_else(|| semantic("duration overflow"))
}

fn parse_timestamp(s: &str) -> Result<u64, Err> {
    let s = s.trim();
    if s.len() < 19 || !s.is_ascii() {
        return Err(syntax("bad timestamp format"));
    }
    let b = s.as_bytes();
    if b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b' ' && b[10] != b'T')
        || b[13] != b':'
        || b[16] != b':'
    {
        return Err(syntax("bad timestamp format"));
    }
    let y: i64 = s[0..4].parse().map_err(|_| syntax("bad year"))?;
    let mo: u32 = s[5..7].parse().map_err(|_| syntax("bad month"))?;
    let d: u32 = s[8..10].parse().map_err(|_| syntax("bad day"))?;
    let h: u64 = s[11..13].parse().map_err(|_| syntax("bad hour"))?;
    let mi: u64 = s[14..16].parse().map_err(|_| syntax("bad minute"))?;
    let sec: u64 = s[17..19].parse().map_err(|_| syntax("bad second"))?;
    let max_day = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        _ => return Err(syntax("timestamp out of range")),
    };
    if d == 0 || d > max_day || h > 23 || mi > 59 || sec > 59 {
        return Err(syntax("timestamp out of range"));
    }
    let mut frac = 0u64;
    if s.len() > 19 {
        if b[19] != b'.' || s.len() > 26 {
            return Err(syntax("bad timestamp fraction"));
        }
        let f = &s[20..];
        if !f.chars().all(|c| c.is_ascii_digit()) || f.is_empty() {
            return Err(syntax("bad timestamp fraction"));
        }
        let digits: u64 = f.parse().map_err(|_| syntax("bad timestamp fraction"))?;
        frac = digits * 10u64.pow((6 - f.len()) as u32);
    }
    let days = days_from_civil(y, mo, d);
    if days < 0 {
        return Err(syntax("timestamp before epoch"));
    }
    Ok(days as u64 * 86_400_000_000 + h * 3_600_000_000 + mi * 60_000_000 + sec * 1_000_000 + frac)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m as i64 + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}
