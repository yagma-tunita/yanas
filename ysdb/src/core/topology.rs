use crate::core::crc32c::crc32c;
use crate::core::error::{Err, ErrCode};
use std::collections::BTreeSet;

const TOPO_MAGIC: &[u8; 8] = b"YTOPO001";
pub const MAX_REDUNDANCY: u32 = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionSpec {
    pub name: String,
    pub start_key: Vec<u8>,
    pub end_key: Option<Vec<u8>>,
    pub replicas: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topology {
    pub redundancy_limit: u32,
    pub partitions: Vec<PartitionSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicaAssignment {
    pub index: usize,
    pub partition: String,
    pub start_key: Vec<u8>,
    pub end_key: Option<Vec<u8>>,
    pub effective_replicas: u32,
    pub assigned: Vec<String>,
    pub under_replicated: bool,
}

fn invalid(msg: impl Into<String>) -> Err {
    Err::new(ErrCode::InvalidArg, msg)
}

fn corrupt(msg: impl Into<String>) -> Err {
    Err::new(ErrCode::Corrupt, msg)
}

impl Topology {
    pub fn new(redundancy_limit: u32, partitions: Vec<PartitionSpec>) -> Result<Self, Err> {
        let t = Self {
            redundancy_limit,
            partitions,
        };
        t.validate()?;
        Ok(t)
    }

    pub fn validate(&self) -> Result<(), Err> {
        if self.redundancy_limit == 0 || self.redundancy_limit > MAX_REDUNDANCY {
            return Err(invalid(format!(
                "redundancy_limit must be in 1..={MAX_REDUNDANCY}"
            )));
        }
        if self.partitions.is_empty() {
            return Err(invalid("topology requires at least one partition"));
        }
        let mut names = BTreeSet::new();
        let mut expected_start: Option<&[u8]> = Some(&[]);
        for (idx, p) in self.partitions.iter().enumerate() {
            if p.name.is_empty() || p.name.len() > 255 {
                return Err(invalid("partition name must be 1..=255 bytes"));
            }
            if !names.insert(p.name.as_str()) {
                return Err(invalid(format!("duplicate partition name '{}'", p.name)));
            }
            if p.replicas == 0 || p.replicas > self.redundancy_limit {
                return Err(invalid(format!(
                    "partition '{}' replicas {} must be in 1..={}",
                    p.name, p.replicas, self.redundancy_limit
                )));
            }
            if idx == 0 {
                if !p.start_key.is_empty() {
                    return Err(invalid("first partition must start at empty key"));
                }
            } else if expected_start != Some(p.start_key.as_slice()) {
                return Err(invalid(format!(
                    "partition '{}' start does not continue previous partition",
                    p.name
                )));
            }
            if let Some(end) = &p.end_key {
                if end <= &p.start_key {
                    return Err(invalid(format!(
                        "partition '{}' end must be greater than start",
                        p.name
                    )));
                }
                if idx + 1 == self.partitions.len() {
                    return Err(invalid("last partition must have no end key"));
                }
                expected_start = Some(end);
            } else if idx + 1 != self.partitions.len() {
                return Err(invalid("only the last partition may have no end key"));
            }
        }
        Ok(())
    }

    pub fn partition_index_for_key(&self, key: &[u8]) -> Result<usize, Err> {
        for (idx, p) in self.partitions.iter().enumerate() {
            let after_start = key >= p.start_key.as_slice();
            let before_end = p.end_key.as_deref().is_none_or(|end| key < end);
            if after_start && before_end {
                return Ok(idx);
            }
        }
        Err(invalid("key does not match any partition"))
    }

    pub fn partition_for_key(&self, key: &[u8]) -> Result<(usize, &PartitionSpec), Err> {
        let idx = self.partition_index_for_key(key)?;
        Ok((idx, &self.partitions[idx]))
    }

    pub fn effective_replicas(&self, partition_idx: usize) -> Result<u32, Err> {
        let p = self
            .partitions
            .get(partition_idx)
            .ok_or_else(|| invalid("partition index out of range"))?;
        Ok(p.replicas.min(self.redundancy_limit))
    }

    pub fn assign_partition_replicas(
        &self,
        partition_idx: usize,
        nodes: &[String],
    ) -> Result<Vec<String>, Err> {
        let p = self
            .partitions
            .get(partition_idx)
            .ok_or_else(|| invalid("partition index out of range"))?;
        validate_nodes(nodes)?;
        let want = p.replicas.min(self.redundancy_limit) as usize;
        let mut ranked: Vec<(u64, &str, &String)> = nodes
            .iter()
            .map(|n| (replica_rank(&p.name, n), n.as_str(), n))
            .collect();
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
        Ok(ranked
            .into_iter()
            .take(want.min(nodes.len()))
            .map(|(_, _, n)| n.clone())
            .collect())
    }

    pub fn assign_replicas(&self, key: &[u8], nodes: &[String]) -> Result<Vec<String>, Err> {
        let idx = self.partition_index_for_key(key)?;
        self.assign_partition_replicas(idx, nodes)
    }

    pub fn replica_plan(&self, nodes: &[String]) -> Result<Vec<ReplicaAssignment>, Err> {
        validate_nodes(nodes)?;
        let mut out = Vec::with_capacity(self.partitions.len());
        for (idx, p) in self.partitions.iter().enumerate() {
            let effective = p.replicas.min(self.redundancy_limit);
            let assigned = self.assign_partition_replicas(idx, nodes)?;
            let under_replicated = assigned.len() < effective as usize;
            out.push(ReplicaAssignment {
                index: idx,
                partition: p.name.clone(),
                start_key: p.start_key.clone(),
                end_key: p.end_key.clone(),
                effective_replicas: effective,
                assigned,
                under_replicated,
            });
        }
        Ok(out)
    }

    pub fn encode(&self) -> Result<Vec<u8>, Err> {
        self.validate()?;
        let mut out = Vec::new();
        out.extend_from_slice(TOPO_MAGIC);
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&self.redundancy_limit.to_le_bytes());
        out.extend_from_slice(&(self.partitions.len() as u32).to_le_bytes());
        for p in &self.partitions {
            put_bytes_u16(&mut out, p.name.as_bytes())?;
            put_bytes_u32(&mut out, &p.start_key)?;
            match &p.end_key {
                Some(end) => {
                    out.push(1);
                    put_bytes_u32(&mut out, end)?;
                }
                None => out.push(0),
            }
            out.extend_from_slice(&p.replicas.to_le_bytes());
        }
        let crc = crc32c(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Err> {
        if bytes.len() < 8 + 4 + 4 + 4 + 4 || &bytes[0..8] != TOPO_MAGIC {
            return Err(corrupt("bad topology file header"));
        }
        let body = &bytes[..bytes.len() - 4];
        let stored = u32::from_le_bytes(bytes[bytes.len() - 4..].try_into().unwrap());
        if crc32c(body) != stored {
            return Err(corrupt("topology file crc mismatch"));
        }
        let mut cur = TopoCur { data: body, pos: 8 };
        let version = cur.u32()?;
        if version != 1 {
            return Err(corrupt(format!("unsupported topology version {version}")));
        }
        let redundancy_limit = cur.u32()?;
        let n = cur.u32()? as usize;
        if n > 100_000 {
            return Err(corrupt("too many topology partitions"));
        }
        let mut partitions = Vec::with_capacity(n);
        for _ in 0..n {
            let name = cur.str_u16()?;
            let start_key = cur.bytes_u32()?.to_vec();
            let has_end = cur.u8()?;
            let end_key = match has_end {
                0 => None,
                1 => Some(cur.bytes_u32()?.to_vec()),
                _ => return Err(corrupt("bad topology partition end flag")),
            };
            let replicas = cur.u32()?;
            partitions.push(PartitionSpec {
                name,
                start_key,
                end_key,
                replicas,
            });
        }
        if cur.pos != body.len() {
            return Err(corrupt("trailing bytes in topology file"));
        }
        let t = Self {
            redundancy_limit,
            partitions,
        };
        t.validate()
            .map_err(|_| corrupt("invalid topology metadata"))?;
        Ok(t)
    }
}

fn validate_nodes(nodes: &[String]) -> Result<(), Err> {
    let mut seen = BTreeSet::new();
    for n in nodes {
        if n.is_empty() || n.len() > 255 {
            return Err(invalid("replica node name must be 1..=255 bytes"));
        }
        if !seen.insert(n.as_str()) {
            return Err(invalid(format!("duplicate replica node '{n}'")));
        }
    }
    Ok(())
}

fn replica_rank(partition: &str, node: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in partition
        .as_bytes()
        .iter()
        .chain(b"\0")
        .chain(node.as_bytes())
    {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h
}

fn put_bytes_u16(out: &mut Vec<u8>, b: &[u8]) -> Result<(), Err> {
    if b.len() > u16::MAX as usize {
        return Err(invalid("topology field too long"));
    }
    out.extend_from_slice(&(b.len() as u16).to_le_bytes());
    out.extend_from_slice(b);
    Ok(())
}

fn put_bytes_u32(out: &mut Vec<u8>, b: &[u8]) -> Result<(), Err> {
    if b.len() > u32::MAX as usize {
        return Err(invalid("topology field too long"));
    }
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b);
    Ok(())
}

struct TopoCur<'a> {
    data: &'a [u8],
    pos: usize,
}

impl TopoCur<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], Err> {
        if self
            .pos
            .checked_add(n)
            .is_none_or(|end| end > self.data.len())
        {
            return Err(corrupt("truncated topology"));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, Err> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Err> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, Err> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn bytes_u32(&mut self) -> Result<&[u8], Err> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn str_u16(&mut self) -> Result<String, Err> {
        let n = self.u16()? as usize;
        let b = self.take(n)?;
        String::from_utf8(b.to_vec()).map_err(|_| corrupt("topology name is not utf-8"))
    }
}
