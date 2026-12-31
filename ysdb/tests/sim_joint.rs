use std::collections::BTreeMap;
use std::path::PathBuf;
use ysdb::core::db::Database;
use ysdb::core::fs::temp_test_dir;
use ysdb::core::types::WriteOp;
use ysdb::sql::{ExecResult, SqlValue, execute};

const EPOCH_US: u64 = 1_704_067_200_000_000; // 2024-01-01 00:00:00 UTC

fn sim_ts(ns: u64) -> u64 {
    EPOCH_US + ns / 1000
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sim/out")
}

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

impl Json {
    fn obj(&self) -> &BTreeMap<String, Json> {
        match self {
            Json::Obj(m) => m,
            other => panic!("expected object, got {other:?}"),
        }
    }
    fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(a) => a,
            other => panic!("expected array, got {other:?}"),
        }
    }
    fn get(&self, key: &str) -> &Json {
        self.obj()
            .get(key)
            .unwrap_or_else(|| panic!("missing key {key} in {self:?}"))
    }
    fn str(&self) -> &str {
        match self {
            Json::Str(s) => s,
            other => panic!("expected string, got {other:?}"),
        }
    }
    fn i64(&self) -> i64 {
        match self {
            Json::Num(n) => *n as i64,
            other => panic!("expected number, got {other:?}"),
        }
    }
    fn f64(&self) -> f64 {
        match self {
            Json::Num(n) => *n,
            other => panic!("expected number, got {other:?}"),
        }
    }
}

struct JsonParser<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            b: s.as_bytes(),
            pos: 0,
        }
    }
    fn skip_ws(&mut self) {
        while self.pos < self.b.len() && self.b[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }
    fn parse_value(&mut self) -> Json {
        self.skip_ws();
        match self.peek().expect("unexpected end of json") {
            b'{' => self.parse_obj(),
            b'[' => self.parse_arr(),
            b'"' => Json::Str(self.parse_str()),
            b't' => {
                self.expect_lit("true");
                Json::Bool(true)
            }
            b'f' => {
                self.expect_lit("false");
                Json::Bool(false)
            }
            b'n' => {
                self.expect_lit("null");
                Json::Null
            }
            _ => self.parse_num(),
        }
    }
    fn expect_lit(&mut self, lit: &str) {
        assert!(self.b[self.pos..].starts_with(lit.as_bytes()));
        self.pos += lit.len();
    }
    fn parse_obj(&mut self) -> Json {
        self.pos += 1;
        let mut map = BTreeMap::new();
        loop {
            self.skip_ws();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                break;
            }
            let key = self.parse_str();
            self.skip_ws();
            assert_eq!(self.peek(), Some(b':'));
            self.pos += 1;
            let val = self.parse_value();
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                other => panic!("bad object separator {other:?}"),
            }
        }
        Json::Obj(map)
    }
    fn parse_arr(&mut self) -> Json {
        self.pos += 1;
        let mut out = Vec::new();
        loop {
            self.skip_ws();
            if self.peek() == Some(b']') {
                self.pos += 1;
                break;
            }
            out.push(self.parse_value());
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                other => panic!("bad array separator {other:?}"),
            }
        }
        Json::Arr(out)
    }
    fn parse_str(&mut self) -> String {
        assert_eq!(self.peek(), Some(b'"'));
        self.pos += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let c = self.b[self.pos];
            self.pos += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = self.b[self.pos];
                    self.pos += 1;
                    match e {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let hex = std::str::from_utf8(&self.b[self.pos..self.pos + 4]).unwrap();
                            let code = u32::from_str_radix(hex, 16).unwrap();
                            self.pos += 4;
                            let ch = char::from_u32(code).unwrap_or('\u{FFFD}');
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        other => panic!("bad escape {other}"),
                    }
                }
                other => out.push(other),
            }
        }
        String::from_utf8(out).unwrap()
    }
    fn parse_num(&mut self) -> Json {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.b[start..self.pos]).unwrap();
        Json::Num(s.parse::<f64>().unwrap())
    }
}

fn parse_json(s: &str) -> Json {
    let mut p = JsonParser::new(s);
    let v = p.parse_value();
    p.skip_ws();
    assert_eq!(p.pos, p.b.len(), "trailing json bytes");
    v
}

fn read_line<'a>(bytes: &'a [u8], pos: &mut usize) -> &'a str {
    let start = *pos;
    while *pos < bytes.len() && bytes[*pos] != b'\n' {
        *pos += 1;
    }
    let end = *pos;
    if *pos < bytes.len() {
        *pos += 1;
    }
    std::str::from_utf8(&bytes[start..end])
        .unwrap()
        .trim_end_matches('\r')
}

#[derive(Debug)]
struct CheckpointMeta {
    sim: String,
    time_ns: u64,
    seq: u64,
    digest: String,
    content: String,
    state_bytes: usize,
    scene: Json,
    journal: Vec<(u64, String)>,
}

fn parse_checkpoint(bytes: &[u8]) -> CheckpointMeta {
    let mut pos = 0usize;
    assert_eq!(read_line(bytes, &mut pos), "YANAS-CHECKPOINT 1");
    let sim_line = read_line(bytes, &mut pos);
    let sim = sim_line.strip_prefix("sim ").expect("sim line").to_string();
    let mut time_ns = None;
    let mut seq = None;
    let mut digest = None;
    let mut content = None;
    let state_bytes = loop {
        let line = read_line(bytes, &mut pos);
        if let Some(v) = line.strip_prefix("time ") {
            time_ns = Some(v.parse::<u64>().unwrap());
        } else if let Some(v) = line.strip_prefix("seq ") {
            seq = Some(v.parse::<u64>().unwrap());
        } else if let Some(v) = line.strip_prefix("digest ") {
            digest = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("content ") {
            content = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("state ") {
            break v.parse::<usize>().unwrap();
        } else {
            panic!("unexpected checkpoint header line: {line:?}");
        }
    };
    pos += state_bytes;
    while pos < bytes.len() && matches!(bytes[pos], b'\r' | b'\n') {
        pos += 1;
    }
    let scene_line = read_line(bytes, &mut pos);
    let scene_len: usize = scene_line
        .strip_prefix("scene ")
        .expect("scene line")
        .parse()
        .unwrap();
    let scene_start = pos;
    let scene_text = std::str::from_utf8(&bytes[scene_start..scene_start + scene_len]).unwrap();
    let scene = parse_json(scene_text);
    pos += scene_len;
    while pos < bytes.len() && matches!(bytes[pos], b'\r' | b'\n') {
        pos += 1;
    }
    let journal_line = read_line(bytes, &mut pos);
    let journal_len: usize = journal_line
        .strip_prefix("journal ")
        .expect("journal line")
        .parse()
        .unwrap();
    let mut journal = Vec::new();
    for _ in 0..journal_len {
        let line = read_line(bytes, &mut pos);
        let (t, cmd) = line.split_once('\t').expect("journal tab");
        journal.push((t.parse::<u64>().unwrap(), cmd.to_string()));
    }
    let end = read_line(bytes, &mut pos);
    assert_eq!(end, "end");
    CheckpointMeta {
        sim,
        time_ns: time_ns.unwrap(),
        seq: seq.unwrap(),
        digest: digest.unwrap(),
        content: content.unwrap(),
        state_bytes,
        scene,
        journal,
    }
}

fn parse_external_journal(text: &str) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (t, cmd) = line.split_once('\t').expect("journal entry");
        out.push((t.parse::<u64>().unwrap(), cmd.to_string()));
    }
    out
}

fn parse_csv(text: &str) -> Vec<BTreeMap<String, String>> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header: Vec<String> = lines
        .next()
        .expect("csv header")
        .split(',')
        .map(|s| s.to_string())
        .collect();
    let mut out = Vec::new();
    for line in lines {
        let vals: Vec<&str> = line.split(',').collect();
        assert_eq!(vals.len(), header.len());
        let mut row = BTreeMap::new();
        for (h, v) in header.iter().zip(vals) {
            row.insert(h.clone(), v.to_string());
        }
        out.push(row);
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
struct DeviceAgg {
    name: String,
    kind: String,
    port_count: i64,
    rx: i64,
    tx: i64,
    drop: i64,
}

fn state_devices(state: &Json) -> Vec<DeviceAgg> {
    let mut out = Vec::new();
    for d in state.get("devices").arr() {
        let ports = d.get("ports").arr();
        let mut rx = 0i64;
        let mut tx = 0i64;
        let mut drop = 0i64;
        for p in ports {
            rx += p.get("rx").i64();
            tx += p.get("tx").i64();
            drop += p.get("drop").i64();
        }
        out.push(DeviceAgg {
            name: d.get("name").str().to_string(),
            kind: d.get("kind").str().to_string(),
            port_count: ports.len() as i64,
            rx,
            tx,
            drop,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn i64_bytes(v: i64) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}

fn pk_bytes(v: i64) -> Vec<u8> {
    ((v as u64) ^ (1u64 << 63)).to_be_bytes().to_vec()
}

fn f64_bytes(v: f64) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}

fn put_op(table: &str, row: Vec<u8>, qual: &str, value: Vec<u8>, ts: u64) -> WriteOp {
    WriteOp::Put {
        table: table.to_string(),
        row_key: row,
        family: "cf_default".to_string(),
        qualifier: qual.as_bytes().to_vec(),
        ts: Some(ts),
        value,
    }
}

fn report_ops(report: &Json) -> Vec<WriteOp> {
    let row = pk_bytes(report.get("time").i64());
    let ts = sim_ts(report.get("time").i64() as u64);
    let fields = [
        ("devices", report.get("devices").i64()),
        ("links", report.get("links").i64()),
        ("rx_frames", report.get("rxFrames").i64()),
        ("tx_frames", report.get("txFrames").i64()),
        ("link_bytes", report.get("linkBytes").i64()),
        ("udp_sink_packets", report.get("udpSinkPackets").i64()),
        ("udp_sink_bytes", report.get("udpSinkBytes").i64()),
    ];
    let mut ops: Vec<WriteOp> = fields
        .iter()
        .map(|(q, v)| put_op("sim_reports", row.clone(), q, i64_bytes(*v), ts))
        .collect();
    ops.push(put_op(
        "sim_reports",
        row,
        "throughput_bps",
        f64_bytes(report.get("throughputBps").f64()),
        ts,
    ));
    ops
}

fn device_ops(state: &Json) -> (u64, Vec<WriteOp>) {
    let ts = sim_ts(state.get("time").i64() as u64);
    let mut ops = Vec::new();
    for d in state_devices(state) {
        let row = d.name.as_bytes().to_vec();
        ops.push(put_op(
            "sim_devices",
            row.clone(),
            "kind",
            d.kind.as_bytes().to_vec(),
            ts,
        ));
        ops.push(put_op(
            "sim_devices",
            row.clone(),
            "port_count",
            i64_bytes(d.port_count),
            ts,
        ));
        ops.push(put_op(
            "sim_devices",
            row.clone(),
            "rx",
            i64_bytes(d.rx),
            ts,
        ));
        ops.push(put_op(
            "sim_devices",
            row.clone(),
            "tx",
            i64_bytes(d.tx),
            ts,
        ));
        ops.push(put_op("sim_devices", row, "drop", i64_bytes(d.drop), ts));
    }
    (ts, ops)
}

fn query(db: &mut Database, sql: &str) -> Vec<Vec<SqlValue>> {
    match execute(db, sql).unwrap_or_else(|e| panic!("sql failed: {sql}: {e}")) {
        ExecResult::Rows(r) => r.rows,
        ExecResult::Affected { .. } => panic!("expected rows for {sql}"),
    }
}

fn query_one_i64(db: &mut Database, sql: &str) -> i64 {
    let rows = query(db, sql);
    assert_eq!(rows.len(), 1, "{sql}");
    match rows[0][0] {
        SqlValue::Int(v) => v,
        ref other => panic!("expected int for {sql}, got {other:?}"),
    }
}

fn verify_against_sim(db: &mut Database) {
    let out = fixture_dir();
    let journal =
        parse_external_journal(&std::fs::read_to_string(out.join("journal.txt")).unwrap());
    let report0 = parse_json(&std::fs::read_to_string(out.join("report_0.json")).unwrap());
    let report1 = parse_json(&std::fs::read_to_string(out.join("report_1.json")).unwrap());
    let report0_csv = parse_csv(&std::fs::read_to_string(out.join("report_0.csv")).unwrap());
    let report1_csv = parse_csv(&std::fs::read_to_string(out.join("report_1.csv")).unwrap());
    let state0 = parse_json(&std::fs::read_to_string(out.join("state_0.json")).unwrap());
    let state1 = parse_json(&std::fs::read_to_string(out.join("state_1.json")).unwrap());
    let ckpt = parse_checkpoint(&std::fs::read(out.join("checkpoint.snap")).unwrap());

    // CSV and JSON experiment reports must agree.
    let csv_fields = [
        ("time_ns", "time"),
        ("devices", "devices"),
        ("links", "links"),
        ("rx_frames", "rxFrames"),
        ("tx_frames", "txFrames"),
        ("link_bytes", "linkBytes"),
        ("throughput_bps", "throughputBps"),
        ("udp_sink_packets", "udpSinkPackets"),
        ("udp_sink_bytes", "udpSinkBytes"),
    ];
    for (csv, json) in [(&report0_csv, &report0), (&report1_csv, &report1)] {
        assert_eq!(csv.len(), 1);
        for (csv_key, json_key) in csv_fields {
            let a: f64 = csv[0].get(csv_key).unwrap().parse().unwrap();
            let b = json.get(json_key).f64();
            assert!((a - b).abs() < 1e-6, "{csv_key} {a} vs {b}");
        }
    }

    // Journal rows and checkpoint-era snapshot.
    let rows = query(
        db,
        "SELECT seq, sim_time_ns, command FROM sim_journal ORDER BY seq",
    );
    assert_eq!(rows.len(), journal.len());
    for (i, (t, cmd)) in journal.iter().enumerate() {
        assert_eq!(rows[i][0], SqlValue::Int(i as i64));
        assert_eq!(rows[i][1], SqlValue::Int(*t as i64));
        assert_eq!(rows[i][2], SqlValue::Text(cmd.clone()));
    }
    let snap_seq = db.snapshot_seq("sim_checkpoint").expect("snapshot exists");
    let rows = query(
        db,
        "SELECT seq, command FROM sim_journal AS OF SNAPSHOT sim_checkpoint ORDER BY seq",
    );
    assert_eq!(rows.len(), ckpt.journal.len());
    for (i, (t, cmd)) in ckpt.journal.iter().enumerate() {
        assert_eq!(rows[i][0], SqlValue::Int(i as i64));
        assert_eq!(rows[i][1], SqlValue::Text(cmd.clone()));
        assert_eq!(&journal[i], &(*t, cmd.clone()));
    }
    assert_eq!(
        query_one_i64(
            db,
            &format!("SELECT COUNT(*) FROM sim_journal AS KNOWN SEQ {snap_seq}")
        ),
        ckpt.journal.len() as i64
    );
    assert_eq!(
        query_one_i64(
            db,
            "SELECT COUNT(*) FROM sim_journal AS OF TIMESTAMP '2024-01-01 00:00:02'"
        ),
        3
    );
    assert_eq!(
        query_one_i64(
            db,
            "SELECT COUNT(*) FROM sim_journal WHERE command LIKE 'run %'"
        ),
        3
    );
    assert_eq!(
        query_one_i64(db, "SELECT COUNT(*) FROM sim_journal WHERE sim_time_ns = 0"),
        3
    );

    // Reports ingested with JSON values and SQL time travel.
    let rows = query(
        db,
        "SELECT time_ns, devices, links, rx_frames, tx_frames, link_bytes, udp_sink_packets, udp_sink_bytes, throughput_bps FROM sim_reports ORDER BY time_ns",
    );
    assert_eq!(rows.len(), 2);
    for (row, report) in rows.iter().zip([&report0, &report1]) {
        assert_eq!(row[0], SqlValue::Int(report.get("time").i64()));
        assert_eq!(row[1], SqlValue::Int(report.get("devices").i64()));
        assert_eq!(row[2], SqlValue::Int(report.get("links").i64()));
        assert_eq!(row[3], SqlValue::Int(report.get("rxFrames").i64()));
        assert_eq!(row[4], SqlValue::Int(report.get("txFrames").i64()));
        assert_eq!(row[5], SqlValue::Int(report.get("linkBytes").i64()));
        assert_eq!(row[6], SqlValue::Int(report.get("udpSinkPackets").i64()));
        assert_eq!(row[7], SqlValue::Int(report.get("udpSinkBytes").i64()));
        match row[8] {
            SqlValue::Float(v) => {
                assert!((v - report.get("throughputBps").f64()).abs() < 1e-6)
            }
            ref other => panic!("expected float, got {other:?}"),
        }
    }
    assert_eq!(
        query_one_i64(
            db,
            "SELECT COUNT(*) FROM sim_reports AS OF TIMESTAMP '2024-01-01 00:00:04'"
        ),
        1
    );
    assert_eq!(query_one_i64(db, "SELECT COUNT(*) FROM sim_reports"), 2);
    assert_eq!(
        query_one_i64(db, "SELECT SUM(udp_sink_packets) FROM sim_reports"),
        report0.get("udpSinkPackets").i64() + report1.get("udpSinkPackets").i64()
    );
    assert_eq!(
        query_one_i64(db, "SELECT MAX(udp_sink_bytes) FROM sim_reports"),
        report0
            .get("udpSinkBytes")
            .i64()
            .max(report1.get("udpSinkBytes").i64())
    );

    // Devices/states: latest reflects state_1, time travel reflects state_0.
    let mut expected0 = state_devices(&state0);
    let expected1 = state_devices(&state1);
    expected0.sort_by(|a, b| a.name.cmp(&b.name));
    let rows = query(
        db,
        "SELECT device, kind, port_count, rx, tx, drop FROM sim_devices ORDER BY device",
    );
    assert_eq!(rows.len(), expected1.len());
    for (row, d) in rows.iter().zip(&expected1) {
        assert_eq!(row[0], SqlValue::Text(d.name.clone()));
        assert_eq!(row[1], SqlValue::Text(d.kind.clone()));
        assert_eq!(row[2], SqlValue::Int(d.port_count));
        assert_eq!(row[3], SqlValue::Int(d.rx));
        assert_eq!(row[4], SqlValue::Int(d.tx));
        assert_eq!(row[5], SqlValue::Int(d.drop));
    }
    let snap_rows = query(
        db,
        "SELECT device, kind, port_count, rx, tx, drop FROM sim_devices AS OF SNAPSHOT sim_checkpoint ORDER BY device",
    );
    assert_eq!(snap_rows.len(), expected0.len());
    for (row, d) in snap_rows.iter().zip(&expected0) {
        assert_eq!(row[0], SqlValue::Text(d.name.clone()));
        assert_eq!(row[1], SqlValue::Text(d.kind.clone()));
        assert_eq!(row[2], SqlValue::Int(d.port_count));
        assert_eq!(row[3], SqlValue::Int(d.rx));
        assert_eq!(row[4], SqlValue::Int(d.tx));
        assert_eq!(row[5], SqlValue::Int(d.drop));
    }
    let rows = query(
        db,
        "SELECT tx FROM sim_devices AS OF TIMESTAMP '2024-01-01 00:00:04' WHERE device = 'A'",
    );
    let a0 = expected0.iter().find(|d| d.name == "A").unwrap();
    match rows[0][0] {
        SqlValue::Int(v) => assert_eq!(v, a0.tx),
        ref other => panic!("expected int, got {other:?}"),
    }
    let hist = query(db, "SELECT HISTORY(tx) FROM sim_devices WHERE device = 'A'");
    assert_eq!(hist.len(), 2);
    let a1 = expected1.iter().find(|d| d.name == "A").unwrap();
    assert_eq!(hist[0][2], SqlValue::Int(a1.tx), "newest history value");
    assert_eq!(hist[1][2], SqlValue::Int(a0.tx), "older history value");

    // Checkpoint metadata ingestion/query.
    let rows = query(
        db,
        "SELECT time_ns, seq, digest, content, state_bytes, scene_devices, scene_ports, journal_entries FROM sim_checkpoints WHERE name = 'workload.snap'",
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], SqlValue::Int(ckpt.time_ns as i64));
    assert_eq!(rows[0][1], SqlValue::Int(ckpt.seq as i64));
    assert_eq!(rows[0][2], SqlValue::Text(ckpt.digest.clone()));
    assert_eq!(rows[0][3], SqlValue::Text(ckpt.content.clone()));
    assert_eq!(rows[0][4], SqlValue::Int(ckpt.state_bytes as i64));
    assert_eq!(
        rows[0][5],
        SqlValue::Int(ckpt.scene.get("devices").arr().len() as i64)
    );
    assert_eq!(
        rows[0][6],
        SqlValue::Int(ckpt.scene.get("ports").arr().len() as i64)
    );
    assert_eq!(rows[0][7], SqlValue::Int(ckpt.journal.len() as i64));

    // Checkpoint metadata agrees with the simulator stdout summary line.
    let stdout = std::fs::read_to_string(out.join("stdout.txt")).unwrap();
    let summary = stdout
        .lines()
        .find(|l| l.starts_with("checkpoint saved to "))
        .expect("checkpoint summary");
    let extract = |key: &str| -> String {
        let start = summary.find(key).unwrap() + key.len();
        let rest = &summary[start..];
        let end = rest.find([' ', ')']).unwrap_or(rest.len());
        rest[..end].to_string()
    };
    assert_eq!(extract("time="), ckpt.time_ns.to_string());
    assert_eq!(extract("commands="), ckpt.journal.len().to_string());
    assert_eq!(extract("digest="), ckpt.digest);
    assert_eq!(ckpt.sim, "0.2.2");
    assert_eq!(ckpt.scene.get("devices").arr().len(), 2);
    assert_eq!(ckpt.scene.get("ports").arr().len(), 2);
}

#[test]
fn joint_verification_with_sim_outputs() {
    let out = fixture_dir();
    let journal =
        parse_external_journal(&std::fs::read_to_string(out.join("journal.txt")).unwrap());
    let report0 = parse_json(&std::fs::read_to_string(out.join("report_0.json")).unwrap());
    let report1 = parse_json(&std::fs::read_to_string(out.join("report_1.json")).unwrap());
    let state0 = parse_json(&std::fs::read_to_string(out.join("state_0.json")).unwrap());
    let state1 = parse_json(&std::fs::read_to_string(out.join("state_1.json")).unwrap());
    let ckpt = parse_checkpoint(&std::fs::read(out.join("checkpoint.snap")).unwrap());
    assert_eq!(ckpt.journal.len(), 3);
    assert_eq!(&ckpt.journal[..], &journal[..3]);

    let dir = temp_test_dir("sim_joint");
    let path = dir.join("sim.yb");
    let mut db = Database::open(&path).unwrap();
    for ddl in [
        "CREATE TABLE sim_journal (seq INT PRIMARY KEY, sim_time_ns INT, command TEXT)",
        "CREATE TABLE sim_reports (time_ns INT PRIMARY KEY, devices INT, links INT, rx_frames INT, tx_frames INT, link_bytes INT, udp_sink_packets INT, udp_sink_bytes INT, throughput_bps FLOAT)",
        "CREATE TABLE sim_devices (device TEXT PRIMARY KEY, kind TEXT, port_count INT, rx INT, tx INT, drop INT)",
        "CREATE TABLE sim_checkpoints (name TEXT PRIMARY KEY, time_ns INT, seq INT, digest TEXT, content TEXT, state_bytes INT, scene_devices INT, scene_ports INT, journal_entries INT)",
    ] {
        execute(&mut db, ddl).unwrap();
    }

    // Checkpoint-era ingestion: first 3 journal entries, state_0, report_0,
    // checkpoint metadata.
    let mut ops = Vec::new();
    for (i, (t, cmd)) in journal.iter().take(3).enumerate() {
        let row = pk_bytes(i as i64);
        let ts = sim_ts(*t);
        ops.push(put_op(
            "sim_journal",
            row.clone(),
            "sim_time_ns",
            i64_bytes(*t as i64),
            ts,
        ));
        ops.push(put_op(
            "sim_journal",
            row,
            "command",
            cmd.as_bytes().to_vec(),
            ts,
        ));
    }
    ops.extend(report_ops(&report0));
    ops.extend(device_ops(&state0).1);
    let ck_row = b"workload.snap".to_vec();
    let ck_ts = sim_ts(ckpt.time_ns);
    ops.push(put_op(
        "sim_checkpoints",
        ck_row.clone(),
        "time_ns",
        i64_bytes(ckpt.time_ns as i64),
        ck_ts,
    ));
    ops.push(put_op(
        "sim_checkpoints",
        ck_row.clone(),
        "seq",
        i64_bytes(ckpt.seq as i64),
        ck_ts,
    ));
    ops.push(put_op(
        "sim_checkpoints",
        ck_row.clone(),
        "digest",
        ckpt.digest.as_bytes().to_vec(),
        ck_ts,
    ));
    ops.push(put_op(
        "sim_checkpoints",
        ck_row.clone(),
        "content",
        ckpt.content.as_bytes().to_vec(),
        ck_ts,
    ));
    ops.push(put_op(
        "sim_checkpoints",
        ck_row.clone(),
        "state_bytes",
        i64_bytes(ckpt.state_bytes as i64),
        ck_ts,
    ));
    ops.push(put_op(
        "sim_checkpoints",
        ck_row.clone(),
        "scene_devices",
        i64_bytes(ckpt.scene.get("devices").arr().len() as i64),
        ck_ts,
    ));
    ops.push(put_op(
        "sim_checkpoints",
        ck_row.clone(),
        "scene_ports",
        i64_bytes(ckpt.scene.get("ports").arr().len() as i64),
        ck_ts,
    ));
    ops.push(put_op(
        "sim_checkpoints",
        ck_row,
        "journal_entries",
        i64_bytes(ckpt.journal.len() as i64),
        ck_ts,
    ));
    db.write_batch(ops).unwrap();
    db.flush().unwrap();
    db.create_snapshot("sim_checkpoint").unwrap();

    // Post-checkpoint ingestion.
    let mut ops = Vec::new();
    for (i, (t, cmd)) in journal.iter().enumerate().skip(3) {
        let row = pk_bytes(i as i64);
        let ts = sim_ts(*t);
        ops.push(put_op(
            "sim_journal",
            row.clone(),
            "sim_time_ns",
            i64_bytes(*t as i64),
            ts,
        ));
        ops.push(put_op(
            "sim_journal",
            row,
            "command",
            cmd.as_bytes().to_vec(),
            ts,
        ));
    }
    ops.extend(report_ops(&report1));
    ops.extend(device_ops(&state1).1);
    db.write_batch(ops).unwrap();
    db.flush().unwrap();
    db.compact().unwrap();
    db.verify_integrity().unwrap();
    verify_against_sim(&mut db);
    drop(db);

    // Time-travel verification must survive reopen (manifest snapshot pinned).
    let mut db = Database::open(&path).unwrap();
    db.verify_integrity().unwrap();
    verify_against_sim(&mut db);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}
