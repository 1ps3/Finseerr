use super::*;
use serde_json::json;

fn film() -> Movie {
    Movie::parse(&json!({"Id":"film","Name":"The Last Tram","ProviderIds":{"Tmdb":"123"},"RunTimeTicks":1_000_000_000u64}),"server:user").unwrap()
}
fn watch(book: &mut Book, from: u32, to: u32) -> usize {
    let now = Instant::now();
    (from..=to)
        .filter(|p| {
            book.sample_at(
                now + Duration::from_secs(u64::from(*p - from)),
                f64::from(*p),
                100.,
                false,
            )
        })
        .count()
}

#[test]
fn gaps_seeks_pauses_and_replays_do_not_count_twice() {
    let mut book = Book::new();
    book.start("s:u", &film(), false, "1080p".into(), None);
    assert_eq!(watch(&mut book, 0, 40), 0);
    assert_eq!(watch(&mut book, 20, 40), 0);
    assert!(!book.sample(95., 100., false));
    assert!(!book.sample(95., 100., true));
    assert!(!book.sample(f64::NAN, 100., false));
    assert_eq!(watch(&mut book, 70, 100), 0);
    assert_eq!(watch(&mut book, 40, 59), 0);
    assert_eq!(watch(&mut book, 59, 60), 1);
    assert_eq!(watch(&mut book, 0, 100), 0);
    assert_eq!(book.ledger.issued.len(), 1);
}
#[test]
fn persisted_resume_preserves_edition_and_repeat_has_a_distinct_serial() {
    let dir = std::env::temp_dir().join(format!("finseerr-ticket-{}", uuid::Uuid::new_v4()));
    let mut movie = film();
    {
        let mut book = Book::open(Some(dir.clone()));
        book.start("s:u", &movie, true, "2160p".into(), None);
        assert_eq!(watch(&mut book, 0, 60), 0);
    }
    {
        let mut book = Book::open(Some(dir.clone()));
        movie.resume = 60.;
        book.start("s:other", &movie, false, "720p".into(), None);
        assert_eq!(watch(&mut book, 60, 95), 0);
        book.start("s:u", &movie, false, "2160p".into(), None);
        assert_eq!(watch(&mut book, 60, 90), 1);
        assert!(book.ledger.issued[0].cinema);
        assert_eq!(book.ledger.issued[0].quality, "4K UHD");
        movie.resume = 92.;
        book.start("s:u", &movie, false, "2160p".into(), None);
        assert_eq!(watch(&mut book, 0, 100), 0);
        movie.resume = 0.;
        book.start("s:u", &movie, false, "1080p".into(), None);
        assert_eq!(watch(&mut book, 0, 90), 1);
        assert_eq!(book.ledger.issued[1].screening, 2);
        assert_eq!(book.ledger.issued[1].serial, 2);
        assert!(!book.ledger.issued[1].cinema);
    }
    assert_eq!(read_ledger(&dir).unwrap().issued.len(), 2);
    fs::write(dir.join("book-v1.json"), b"{").unwrap();
    assert_eq!(read_ledger(&dir).unwrap().issued.len(), 2);
    fs::remove_file(dir.join("book-v1.json")).unwrap();
    assert_eq!(read_ledger(&dir).unwrap().issued.len(), 2);
    fs::remove_file(dir.join("book-v1.backup")).unwrap();
    fs::remove_dir(dir).unwrap();
}
#[test]
fn invalid_local_records_are_preserved() {
    let dir = std::env::temp_dir().join(format!("finseerr-ticket-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("book-v1.json");
    fs::write(&file, b"bad").unwrap();
    let mut book = Book::open(Some(dir.clone()));
    assert!(book.failed.load(Ordering::Acquire));
    book.start("s:u", &film(), false, "".into(), None);
    watch(&mut book, 0, 5);
    drop(book);
    assert_eq!(fs::read(&file).unwrap(), b"bad");
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn quitting_immediately_after_an_award_flushes_and_restores_the_stub() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = Book::open(Some(dir.path().to_owned()));
    book.start("server:user", &film(), false, "1080p".into(), None);
    assert_eq!(watch(&mut book, 0, 90), 1);
    book.finish_writes().unwrap().join().unwrap();
    let reopened = Book::open(Some(dir.path().to_owned()));
    assert_eq!(reopened.ledger.issued.len(), 1);
    let ticket = &reopened.ledger.issued[0];
    assert_eq!(ticket.account, "server:user");
    assert_eq!(ticket.title, "The Last Tram");
    // Test mode skips artwork generation. A missing cache file still renders
    // a complete background from the ticket without rewriting the collection.
    let image = plate::load(
        &plate::path(dir.path(), ticket.serial),
        ticket.serial,
        ticket.cinema,
    );
    assert_eq!(image.size(0).width.0, 1440);
}
