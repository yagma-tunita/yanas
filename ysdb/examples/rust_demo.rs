use ysdb::core::db::Database;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "demo_rust.yb".into());
    let mut db = Database::open(&path)?;
    db.put_kv("kv", b"hello", b"world")?;
    println!("get_kv = {:?}", db.get_kv("kv", b"hello")?);
    let rows = db.scan_kv("kv", b"")?;
    println!("scan_kv count = {}", rows.len());
    db.flush()?;
    Ok(())
}
