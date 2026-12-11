use repomind::Engine;
use std::{fs, time::Instant};

fn main() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("repo");
    fs::create_dir(&root)?;
    const FILES: usize = 500;
    for index in 0..FILES {
        fs::write(
            root.join(format!("source_{index}.rs")),
            format!("pub fn benchmark_{index}() {{}}\n"),
        )?;
    }
    let mut engine = Engine::open(&root, Some(&temp.path().join("benchmark.sqlite3")))?;
    let start = Instant::now();
    assert_eq!(engine.refresh()?.changed, FILES);
    println!("cold index of {FILES} files: {:?}", start.elapsed());
    fs::write(root.join("source_0.rs"), "pub fn modified() {}\n")?;
    let start = Instant::now();
    assert_eq!(engine.refresh()?.changed, 1);
    println!(
        "reconcile {FILES} files with one change: {:?}",
        start.elapsed()
    );
    Ok(())
}
