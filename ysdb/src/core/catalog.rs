use crate::core::error::{Err, ErrCode};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    Int,
    Float,
    Text,
    Blob,
}

impl ColumnType {
    fn code(self) -> u8 {
        match self {
            ColumnType::Int => 1,
            ColumnType::Float => 2,
            ColumnType::Text => 3,
            ColumnType::Blob => 4,
        }
    }

    fn from_code(code: u8) -> Result<Self, Err> {
        match code {
            1 => Ok(ColumnType::Int),
            2 => Ok(ColumnType::Float),
            3 => Ok(ColumnType::Text),
            4 => Ok(ColumnType::Blob),
            other => Err(Err::new(
                ErrCode::Corrupt,
                format!("unknown column type {other}"),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnDef {
    pub name: String,
    pub col_type: ColumnType,
    pub family: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyEncoding {
    /// Historical v1/v2 encoding: raw big-endian bytes for INT keys.
    #[default]
    LegacyBigEndian,
    /// Order-preserving signed INT encoding (sign bit flipped).
    SignedOrder,
}

impl KeyEncoding {
    fn code(self) -> u8 {
        match self {
            KeyEncoding::LegacyBigEndian => 0,
            KeyEncoding::SignedOrder => 1,
        }
    }

    fn from_code(code: u8) -> Result<Self, Err> {
        match code {
            0 => Ok(KeyEncoding::LegacyBigEndian),
            1 => Ok(KeyEncoding::SignedOrder),
            other => Err(Err::new(
                ErrCode::Corrupt,
                format!("unknown primary-key encoding {other}"),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSchema {
    pub name: String,
    pub primary_key: Option<String>,
    pub columns: Vec<ColumnDef>,
    pub families: BTreeMap<String, u32>,
    pub ttl: Option<u64>,
    pub versions: u32,
    pub indexes: BTreeMap<String, String>,
    pub key_encoding: KeyEncoding,
}

impl TableSchema {
    pub fn simple(name: &str) -> Self {
        let mut families = BTreeMap::new();
        families.insert("cf_default".to_string(), 1);
        Self {
            name: name.to_string(),
            primary_key: None,
            columns: Vec::new(),
            families,
            ttl: None,
            versions: 3,
            indexes: BTreeMap::new(),
            key_encoding: KeyEncoding::LegacyBigEndian,
        }
    }

    pub fn family_id(&self, family: &str) -> Option<u32> {
        self.families.get(family).copied()
    }

    pub fn ensure_family(&mut self, family: &str) -> u32 {
        if let Some(id) = self.families.get(family) {
            return *id;
        }
        let next = self
            .families
            .values()
            .copied()
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        self.families.insert(family.to_string(), next);
        next
    }

    pub fn encode(&self) -> Result<Vec<u8>, Err> {
        let mut out = Vec::new();
        out.push(3);
        put_str(&mut out, &self.name)?;
        match &self.primary_key {
            Some(pk) => {
                out.push(1);
                put_str(&mut out, pk)?;
            }
            None => out.push(0),
        }
        put_u32(&mut out, self.columns.len() as u32);
        for c in &self.columns {
            put_str(&mut out, &c.name)?;
            out.push(c.col_type.code());
            put_str(&mut out, &c.family)?;
        }
        put_u32(&mut out, self.families.len() as u32);
        for (name, id) in &self.families {
            put_str(&mut out, name)?;
            put_u32(&mut out, *id);
        }
        match self.ttl {
            Some(ttl) => {
                out.push(1);
                put_u64(&mut out, ttl);
            }
            None => out.push(0),
        }
        put_u32(&mut out, self.versions);
        put_u32(&mut out, self.indexes.len() as u32);
        for (name, col) in &self.indexes {
            put_str(&mut out, name)?;
            put_str(&mut out, col)?;
        }
        out.push(self.key_encoding.code());
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Err> {
        let mut cur = Cur {
            data: bytes,
            pos: 0,
        };
        let version = cur.u8()?;
        if version != 1 && version != 2 && version != 3 {
            return Err(Err::new(
                ErrCode::Corrupt,
                format!("unsupported table schema version {version}"),
            ));
        }
        let name = cur.string()?;
        let primary_key = if cur.u8()? == 1 {
            Some(cur.string()?)
        } else {
            None
        };
        let ncols = cur.u32()? as usize;
        if ncols > 100_000 {
            return Err(Err::new(ErrCode::Corrupt, "too many columns"));
        }
        let mut columns = Vec::with_capacity(ncols);
        for _ in 0..ncols {
            columns.push(ColumnDef {
                name: cur.string()?,
                col_type: ColumnType::from_code(cur.u8()?)?,
                family: cur.string()?,
            });
        }
        let nfam = cur.u32()? as usize;
        if nfam > 100_000 {
            return Err(Err::new(ErrCode::Corrupt, "too many families"));
        }
        let mut families = BTreeMap::new();
        for _ in 0..nfam {
            let fname = cur.string()?;
            let id = cur.u32()?;
            if families.insert(fname, id).is_some() {
                return Err(Err::new(ErrCode::Corrupt, "duplicate family name"));
            }
        }
        let ttl = if cur.u8()? == 1 {
            Some(cur.u64()?)
        } else {
            None
        };
        let versions = cur.u32()?;
        let mut indexes = BTreeMap::new();
        if version >= 2 {
            let n = cur.u32()? as usize;
            if n > 100_000 {
                return Err(Err::new(ErrCode::Corrupt, "too many indexes"));
            }
            for _ in 0..n {
                let k = cur.string()?;
                let v = cur.string()?;
                indexes.insert(k, v);
            }
        }
        let key_encoding = if version >= 3 {
            KeyEncoding::from_code(cur.u8()?)?
        } else {
            KeyEncoding::LegacyBigEndian
        };
        if cur.remaining() != 0 {
            return Err(Err::new(ErrCode::Corrupt, "trailing bytes in schema"));
        }
        Ok(Self {
            name,
            primary_key,
            columns,
            families,
            ttl,
            versions,
            indexes,
            key_encoding,
        })
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) -> Result<(), Err> {
    if s.len() > u16::MAX as usize {
        return Err(Err::new(ErrCode::InvalidArg, "string too long"));
    }
    put_u16(out, s.len() as u16);
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

struct Cur<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cur<'a> {
    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Err> {
        if n > self.remaining() {
            return Err(Err::new(ErrCode::Corrupt, "truncated schema"));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, Err> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, Err> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, Err> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn string(&mut self) -> Result<String, Err> {
        let b = self.take(2)?;
        let n = u16::from_le_bytes([b[0], b[1]]) as usize;
        let raw = self.take(n)?;
        String::from_utf8(raw.to_vec())
            .map_err(|_| Err::new(ErrCode::Corrupt, "invalid utf-8 in schema"))
    }
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub tables: BTreeMap<String, TableSchema>,
}

impl Catalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, name: &str) -> Option<&TableSchema> {
        self.tables.get(name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut TableSchema> {
        self.tables.get_mut(name)
    }

    pub fn create_table(&mut self, schema: TableSchema) -> Result<(), Err> {
        if self.tables.contains_key(&schema.name) {
            return Err(Err::new(
                ErrCode::Exists,
                format!("table '{}' already exists", schema.name),
            ));
        }
        self.tables.insert(schema.name.clone(), schema);
        Ok(())
    }

    pub fn drop_table(&mut self, name: &str) -> Result<TableSchema, Err> {
        self.tables
            .remove(name)
            .ok_or_else(|| Err::new(ErrCode::NotFound, format!("table '{name}' not found")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_roundtrip() {
        let mut s = TableSchema::simple("sensor_data");
        s.primary_key = Some("device_id".into());
        s.columns.push(ColumnDef {
            name: "temperature".into(),
            col_type: ColumnType::Float,
            family: "cf_metrics".into(),
        });
        let id = s.ensure_family("cf_metrics");
        assert_eq!(id, 2);
        s.ttl = Some(30 * 86400);
        s.versions = 8;
        let enc = s.encode().unwrap();
        assert_eq!(TableSchema::decode(&enc).unwrap(), s);
    }

    #[test]
    fn schema_decode_rejects_bad_data() {
        assert_eq!(
            TableSchema::decode(&[]).unwrap_err().read_code(),
            ErrCode::Corrupt
        );
        let s = TableSchema::simple("t");
        let mut enc = s.encode().unwrap();
        enc.push(0);
        assert_eq!(
            TableSchema::decode(&enc).unwrap_err().read_code(),
            ErrCode::Corrupt
        );
    }
}
