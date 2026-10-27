use nby::browser::Browser;
fn main() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..1000 {
        std::fs::write(dir.path().join(format!("file-{i:04}")), []).unwrap();
    }
    let browser = Browser::open(dir.path()).unwrap();
    let queue: Vec<_> = browser.entries.iter().map(|e| e.path.clone()).collect();
    let start = std::time::Instant::now();
    let selected = browser
        .selection_flags(&queue)
        .into_iter()
        .filter(|selected| *selected)
        .count();
    assert_eq!(selected, 1000);
    println!("1,000 entries / 1,000 queued: {:?}", start.elapsed());
}
