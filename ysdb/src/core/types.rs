#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemEntry {
    pub ts: u64,
    pub seq: u64,
    pub value: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub seq: u64,
    pub table: String,
    pub cf_id: u32,
    pub ts: u64,
    pub row_key: Vec<u8>,
    pub qualifier: Vec<u8>,
    pub value: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub ts: u64,
    pub seq: u64,
    pub value: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanEntry {
    pub table: String,
    pub cf_id: u32,
    pub family: String,
    pub row_key: Vec<u8>,
    pub qualifier: Vec<u8>,
    pub ts: u64,
    pub seq: u64,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum WriteOp {
    Put {
        table: String,
        row_key: Vec<u8>,
        family: String,
        qualifier: Vec<u8>,
        ts: Option<u64>,
        value: Vec<u8>,
    },
    Delete {
        table: String,
        row_key: Vec<u8>,
        family: String,
        qualifier: Vec<u8>,
        ts: Option<u64>,
    },
}
