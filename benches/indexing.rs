use repomind::{
    Engine,
    context::{SearchMode, Tokenizer},
    watch::WatchService,
};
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
    let exact = (1..=10)
        .map(|n| (format!("benchmark_{n}"), format!("source_{n}.rs")))
        .collect::<Vec<_>>();
    let mut concepts = Vec::new();
    for (query, contents) in [
        ("login", "authenticate"),
        ("authorize", "permission"),
        ("persist", "storage"),
        ("watch", "notify"),
        ("retry", "backoff"),
        ("cache", "memoize"),
        ("delete", "purge"),
        ("index", "catalog"),
        ("parse", "syntax"),
        ("encrypt", "cipher"),
    ] {
        let path = format!("concept_{contents}.py");
        fs::write(root.join(&path), format!("def {contents}():\n    pass\n"))?;
        concepts.push((query.to_owned(), path));
    }
    for n in 0..10 {
        fs::write(
            root.join(format!("target_{n}.ts")),
            "export function execute() {}\n",
        )?;
        fs::write(
            root.join(format!("importer_{n}.ts")),
            format!("import {{ execute }} from './target_{n}';\nexecute();\n"),
        )?;
    }
    engine.refresh()?;
    engine.search("benchmark_1", SearchMode::Hybrid, 450, Tokenizer::O200k)?;
    for budget in [450, 2_000] {
        for mode in [
            SearchMode::Hybrid,
            SearchMode::Keyword,
            SearchMode::Semantic,
        ] {
            measure(&engine, "definitions", &exact, mode, budget)?;
            measure(&engine, "concepts", &concepts, mode, budget)?;
        }
    }
    let mut graph = Vec::new();
    for n in (0..30).map(|n| n % 10) {
        let start = Instant::now();
        let result = engine.dependents(&format!("target_{n}.ts"), 5)?;
        graph.push(start.elapsed());
        assert_eq!(result.affected.len(), 1);
        assert_eq!(result.affected[0].path, format!("importer_{n}.ts"));
        assert_eq!(result.affected[0].witness[0].line, 1);
    }
    graph.sort();
    println!(
        "imports: 30/30 witnessed answers, p50 {:?}, p95 {:?}",
        graph[15], graph[28]
    );

    let service = WatchService::start(engine)?;
    let path = root.join("source_0.rs");
    let start = Instant::now();
    fs::write(path, "pub fn watch_convergence() {}\n")?;
    let mut stale_hits = 0;
    loop {
        let reader = service.engine()?;
        let old = reader.search("modified", SearchMode::Hybrid, 450, Tokenizer::O200k)?;
        stale_hits += old
            .citations
            .iter()
            .filter(|entry| entry.path == "source_0.rs")
            .count();
        let new = reader.search(
            "watch_convergence",
            SearchMode::Hybrid,
            450,
            Tokenizer::O200k,
        )?;
        if new.text.contains("pub fn watch_convergence") {
            break;
        }
        drop(reader);
        anyhow::ensure!(
            start.elapsed() < std::time::Duration::from_secs(15),
            "watcher failed to converge"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    println!(
        "edit to visible: {:?}, stale citations: {stale_hits}",
        start.elapsed()
    );
    assert_eq!(stale_hits, 0);
    Ok(())
}

fn measure(
    engine: &Engine,
    corpus: &str,
    cases: &[(String, String)],
    mode: SearchMode,
    budget: usize,
) -> anyhow::Result<()> {
    let mut first = 0;
    let mut present = 0;
    let mut latencies = Vec::new();
    let mut tokens = 0;
    let mut bytes = 0;
    for (query, path) in cases.iter().cycle().take(30) {
        let start = Instant::now();
        let pack = engine.search(query, mode, budget, Tokenizer::O200k)?;
        latencies.push(start.elapsed());
        first += usize::from(
            pack.citations
                .first()
                .is_some_and(|citation| &citation.path == path),
        );
        present += usize::from(
            pack.citations
                .iter()
                .any(|citation| &citation.path == path && citation.first_line == 1),
        );
        assert!(pack.tokens <= budget);
        tokens += pack.tokens;
        bytes += pack.text.len();
    }
    latencies.sort();
    println!(
        "{corpus} {mode:?} {budget}: first {first}/30, evidence {present}/30, p50 {:?}, p95 {:?}, mean tokens {}, mean bytes {}",
        latencies[15],
        latencies[28],
        tokens / 30,
        bytes / 30
    );
    if corpus == "definitions" && matches!(mode, SearchMode::Hybrid) {
        assert_eq!(first, 30);
    }
    Ok(())
}
