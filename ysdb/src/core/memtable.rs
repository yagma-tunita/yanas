use crate::core::keys::decode_key;
use crate::core::types::MemEntry;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionNode {
    pub ts: u64,
    pub seq: u64,
    pub value: Option<Vec<u8>>,
    pub next: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct MemTable {
    nodes: Vec<VersionNode>,
    index: HashMap<(Vec<u8>, Vec<u8>), u32>,
    ordered: BTreeMap<Vec<u8>, u32>,
}

impl MemTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.ordered.is_empty()
    }

    pub fn len(&self) -> usize {
        self.ordered.len()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn raw_node(&self, id: u32) -> Option<&VersionNode> {
        self.nodes.get(id as usize)
    }

    pub fn insert(&mut self, encoded_key: Vec<u8>, entry: MemEntry) {
        let ik = match decode_key(&encoded_key) {
            Ok(k) => k,
            Err(_) => panic!("MemTable::insert requires a valid encoded key"),
        };
        let cell = (ik.row_key, ik.qualifier);
        let mut prev: Option<u32> = None;
        let mut cur: Option<u32> = self.index.get(&cell).copied();
        while let Some(cid) = cur {
            let n = &self.nodes[cid as usize];
            if (n.ts, n.seq) > (entry.ts, entry.seq) {
                prev = Some(cid);
                cur = n.next;
            } else {
                break;
            }
        }
        let next = cur;
        let node_id = self.nodes.len() as u32;
        self.nodes.push(VersionNode {
            ts: entry.ts,
            seq: entry.seq,
            value: entry.value,
            next,
        });
        if let Some(pid) = prev {
            self.nodes[pid as usize].next = Some(node_id);
        } else {
            self.index.insert(cell, node_id);
        }
        self.ordered.insert(encoded_key, node_id);
    }

    pub fn chain(&self, row_key: &[u8], qualifier: &[u8]) -> Vec<&VersionNode> {
        let key = (row_key.to_vec(), qualifier.to_vec());
        let mut out = Vec::new();
        let mut cur = self.index.get(&key).copied();
        while let Some(id) = cur {
            let n = &self.nodes[id as usize];
            out.push(n);
            cur = n.next;
        }
        out
    }

    pub fn ordered_keys(&self) -> impl Iterator<Item = &Vec<u8>> {
        self.ordered.keys()
    }

    pub fn range_entries(&self, start: &[u8], end: &[u8]) -> Vec<(Vec<u8>, MemEntry)> {
        self.range_entries_from(start, Some(end))
    }

    pub fn range_entries_from(&self, start: &[u8], end: Option<&[u8]>) -> Vec<(Vec<u8>, MemEntry)> {
        use std::ops::Bound;
        let start_bound = Bound::Included(start.to_vec());
        let iter: Box<dyn Iterator<Item = (&Vec<u8>, &u32)>> = match end {
            Some(end) => Box::new(
                self.ordered
                    .range((start_bound, Bound::Excluded(end.to_vec()))),
            ),
            None => Box::new(self.ordered.range((start_bound, Bound::Unbounded))),
        };
        iter.filter_map(|(k, id)| {
            self.nodes.get(*id as usize).map(|n| {
                (
                    k.clone(),
                    MemEntry {
                        ts: n.ts,
                        seq: n.seq,
                        value: n.value.clone(),
                    },
                )
            })
        })
        .collect()
    }

    pub fn to_entries(&self) -> BTreeMap<Vec<u8>, MemEntry> {
        self.ordered
            .iter()
            .filter_map(|(k, id)| {
                self.nodes.get(*id as usize).map(|n| {
                    (
                        k.clone(),
                        MemEntry {
                            ts: n.ts,
                            seq: n.seq,
                            value: n.value.clone(),
                        },
                    )
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::keys::{InternalKey, encode_key};

    fn key(row: &[u8], ts: u64, seq: u64) -> Vec<u8> {
        encode_key(&InternalKey {
            row_key: row.to_vec(),
            cf_id: 1,
            qualifier: b"c".to_vec(),
            ts,
            seq,
        })
    }

    #[test]
    fn version_chain_is_sorted_even_with_out_of_order_ts() {
        let mut mt = MemTable::new();
        mt.insert(
            key(b"r", 20, 1),
            MemEntry {
                ts: 20,
                seq: 1,
                value: Some(b"v20".to_vec()),
            },
        );
        mt.insert(
            key(b"r", 10, 2),
            MemEntry {
                ts: 10,
                seq: 2,
                value: Some(b"v10".to_vec()),
            },
        );
        mt.insert(
            key(b"r", 30, 3),
            MemEntry {
                ts: 30,
                seq: 3,
                value: Some(b"v30".to_vec()),
            },
        );
        mt.insert(
            key(b"r", 20, 4),
            MemEntry {
                ts: 20,
                seq: 4,
                value: Some(b"v20b".to_vec()),
            },
        );
        let chain = mt.chain(b"r", b"c");
        let got: Vec<(u64, u64)> = chain.iter().map(|n| (n.ts, n.seq)).collect();
        assert_eq!(got, vec![(30, 3), (20, 4), (20, 1), (10, 2)]);
        assert_eq!(mt.len(), 4);
        assert_eq!(mt.to_entries().len(), 4);
    }
}
