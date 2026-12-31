//! Real nodes, between hosts: each a runtime with the root actor, and its node and core as children, syncing over
//! loopback. They tick faster than a host has them, and their checks count for seconds, so that what takes a day
//! takes a few.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use store_bytes::{ask, kept, put, sha256, Frame, Frames, PIECE};
use store_ntwk::{App, Blob, Options};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Node {
    app: Arc<App>,
    home: tempfile::TempDir,
    key: String,
    ticking: tokio::task::JoinHandle<()>,
}

impl Drop for Node {
    fn drop(&mut self) {
        self.ticking.abort();
    }
}

/// How long a check counts here
const LATELY: Duration = Duration::from_secs(8);

/// An app, its keys in `keys`, listed nowhere, that takes no more than `room`
async fn node_with(keys: &Path, room: &str) -> Node {
    let home = tempfile::tempdir().unwrap();
    let sync = ntwk_syncer::free_address().unwrap();
    let opts = Options { keys: keys.to_path_buf(), peers_dir: None, room: room.into(), lately: format!("{}s", LATELY.as_secs()), ..Options::new(home.path(), sync) };
    let app = Arc::new(App::run(opts).await.unwrap());
    let key = app.node().await.unwrap();
    let ticks = Arc::downgrade(&app);
    let ticking = tokio::spawn(async move {
        while let Some(app) = ticks.upgrade() {
            let _ = app.tick().await;
            drop(app);
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
    Node { app, home, key, ticking }
}

async fn node(keys: &Path) -> Node {
    node_with(keys, "").await
}

impl Node {
    async fn meet(&self, others: &[&Node]) {
        for o in others {
            self.app.add_peer(o.app.listen()).await.unwrap();
        }
    }

    /// The one thing that's put, as this node has it
    async fn blob(&self) -> Option<Blob> {
        self.app.blobs("").await.ok()?.pop()
    }

    /// Wait until what's put is as it should be, here
    async fn until(&self, what: &str, is: impl Fn(&Blob) -> bool) -> Blob {
        let begun = Instant::now();
        let mut last = None;
        while begun.elapsed() < Duration::from_secs(90) {
            last = self.blob().await;
            if let Some(b) = last.as_ref().filter(|b| is(b)) {
                println!("{what}: {:?}", begun.elapsed());
                return b.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("never {what}: {last:#?}\n{}", self.app.status().await.unwrap());
    }

    async fn has_ntwk(&self, events: u32) {
        for _ in 0..300 {
            if self.app.ntwks().await.unwrap().iter().any(|c| c.here && c.events >= events) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("never got {events} events: {}", self.app.status().await.unwrap());
    }

    fn piece(&self, hash: &str) -> std::path::PathBuf {
        self.home.path().join("bytes").join(hash)
    }

    fn has_any(&self) -> bool {
        self.home.path().join("bytes").read_dir().is_ok_and(|mut d| d.next().is_some())
    }

    async fn get(&self, hash: &str) -> Result<Vec<u8>, String> {
        for _ in 0..600 {
            if let Some(b) = self.app.fetch("", hash).await?.blob {
                return self.app.bytes(&b).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{hash}: neither here nor nowhere");
    }
}

/// The nodes that hold a copy that counts
fn counted(b: &Blob) -> BTreeSet<&str> {
    b.holders.iter().filter(|h| h.counts).map(|h| h.node.as_str()).collect()
}

/// This many bytes, no two pieces alike
fn data(len: usize) -> Vec<u8> {
    (0u32..).flat_map(|n| n.wrapping_mul(2654435761).to_le_bytes()).take(len).collect()
}

/// The point of it all. Put on one that comes and goes, and isn't a member; two members take it; one of those goes away,
/// and so does the one that put it; a third takes it, to keep two; and it's got from that one alone
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn when_a_copy_goes_away_another_member_takes_it() {
    let keys = tempfile::tempdir().unwrap();
    let k = keys.path();
    let (mac, one, two, three) = tokio::join!(node(k), node(k), node(k), node(k));
    let members = [&one, &two, &three].map(|n| n.key.clone());
    let ntwk = mac.app.start("ours", &members, 0).await.unwrap();
    mac.has_ntwk(1).await;
    let bytes = data(5 * PIECE + 1);
    let (hash, _) = mac.app.put(&ntwk, &bytes).await.unwrap();
    assert_eq!(hash, sha256(&bytes));
    // the third isn't reached yet, so that it's these two
    mac.meet(&[&one, &two]).await;
    one.meet(&[&two]).await;
    let both = BTreeSet::from([one.key.as_str(), two.key.as_str()]);
    for n in [&mac, &one, &two] {
        n.until("two copies", |b| counted(b) == both && b.copies == 2).await;
    }
    drop(mac);

    // there are enough: one that could take it, and knows of it, doesn't
    three.meet(&[&one, &two]).await;
    three.until("two copies, to the third", |b| b.copies == 2).await;
    let begun = Instant::now();
    while begun.elapsed() < LATELY + Duration::from_secs(2) {
        let b = three.blob().await.unwrap();
        assert!(b.copies >= 2 && b.holders.len() == 2, "each is seen again before it stops counting: {b:#?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!three.has_any());

    let gone = two.key.clone();
    drop(two);
    let now = BTreeSet::from([one.key.as_str(), three.key.as_str()]);
    let b = three.until("a third", |b| counted(b) == now).await;
    assert!(b.holders.iter().any(|h| h.node == gone && !h.counts), "what the one that went said stands, and doesn't count");
    let key = three.key.clone();
    drop(one);
    let late = node(k).await;
    late.meet(&[&three]).await;
    late.until("known to a new node", |b| b.holders.iter().any(|h| h.node == key)).await;
    assert!(late.get(&hash).await.unwrap() == bytes);
}

/// A node's own word isn't enough. It says it holds something, and lost it: it isn't seen to, so it doesn't count, until
/// it has got it again
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_that_lost_its_copy_is_found_out_and_gets_it_again() {
    let keys = tempfile::tempdir().unwrap();
    let (one, two) = tokio::join!(node(keys.path()), node(keys.path()));
    let ntwk = one.app.start("ours", &[one.key.clone(), two.key.clone()], 2).await.unwrap();
    one.has_ntwk(1).await;
    let bytes = data(PIECE / 2);
    let (hash, _) = one.app.put(&ntwk, &bytes).await.unwrap();
    // said by itself, it isn't a copy
    let b = one.until("held", |b| b.holders.len() == 1).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!((b.copies, one.blob().await.unwrap().copies, b.holders[0].seen), (0, 0, 0), "no one has seen it");
    one.meet(&[&two]).await;
    one.until("two copies", |b| b.copies == 2).await;

    // two's is damaged: when one asks for it next, it's got again
    std::fs::write(two.piece(&hash), "damaged").unwrap();
    let begun = Instant::now();
    while std::fs::read(two.piece(&hash)).unwrap() != bytes {
        assert!(begun.elapsed() < Duration::from_secs(60), "{}", two.app.status().await.unwrap());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    one.until("two copies again", |b| b.copies == 2).await;

    // and with no one to get it from, it stops counting, though it still says so
    for n in [&one, &two] {
        std::fs::remove_file(n.piece(&hash)).unwrap();
    }
    let b = one.until("none", |b| b.copies == 0).await;
    assert_eq!(b.holders.len(), 2);
    let why = two.get(&hash).await.unwrap_err();
    assert!(why.contains("no node that's connected has all of"), "{why}");
}

/// A member takes what it has room for. One that's added later takes what was put before
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_member_with_room_takes_a_copy() {
    let keys = tempfile::tempdir().unwrap();
    let k = keys.path();
    let (one, small, other) = tokio::join!(node(k), node_with(k, "1M"), node(k));
    let ntwk = one.app.start("ours", &[one.key.clone(), small.key.clone()], 2).await.unwrap();
    one.has_ntwk(1).await;
    let (hash, _) = one.app.put(&ntwk, &data((1 << 20) + 1)).await.unwrap();
    one.meet(&[&small, &other]).await;
    small.meet(&[&other]).await;
    one.until("one copy", |b| b.copies == 1).await;
    // long enough for a member with room to have taken it, almost surely
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert_eq!(one.blob().await.unwrap().holders.len(), 1);
    assert!(!small.has_any() && !other.has_any());

    one.app.member(&ntwk, &other.key, true).await.unwrap();
    let want = BTreeSet::from([one.key.as_str(), other.key.as_str()]);
    one.until("a copy on the new member", |b| counted(b) == want).await;
    // no longer one: its copy doesn't count, whoever saw it
    one.app.member(&ntwk, &other.key, false).await.unwrap();
    one.until("one copy again", |b| b.copies == 1).await;
    assert_eq!(small.get(&hash).await.unwrap().len(), (1 << 20) + 1, "but it can be had by whoever asks for it");
}

/// The next frame that's about bytes
async fn next(c: &mut TcpStream, frames: &mut Frames, waiting: &mut Vec<Frame>) -> Frame {
    let mut buf = vec![0; 1 << 16];
    loop {
        if !waiting.is_empty() {
            return waiting.remove(0);
        }
        let n = tokio::time::timeout(Duration::from_secs(60), c.read(&mut buf)).await.expect("an answer").unwrap();
        assert!(n > 0, "it hung up");
        waiting.extend(frames.take(&buf[..n]).into_iter().filter(|f| !matches!(f, Frame::Other(_))));
    }
}

/// Another app on the machine connects to where a node syncs, and does no handshake. It puts bytes, which the node asks it
/// for; and it's given bytes that only another node has
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_app_puts_bytes_and_gets_them_by_connecting() {
    let keys = tempfile::tempdir().unwrap();
    let (one, far) = tokio::join!(node(keys.path()), node(keys.path()));
    let bytes = data(3 * PIECE + 7);
    let (hash, pieces): (_, Vec<String>) = (sha256(&bytes), bytes.chunks(PIECE).map(sha256).collect());

    let ntwk = one.app.start("ours", &[one.key.clone()], 1).await.unwrap();
    one.has_ntwk(1).await;
    let mut c = TcpStream::connect(one.app.listen()).await.unwrap();
    let (mut frames, mut waiting) = (Frames::default(), Vec::new());
    c.write_all(&put(&hash, bytes.len() as u64, &pieces)).await.unwrap();
    let mut asked = 0;
    loop {
        match next(&mut c, &mut frames, &mut waiting).await {
            Frame::Ask { hash, .. } => {
                asked += 1;
                let n = pieces.iter().position(|p| *p == hash).unwrap();
                c.write_all(&store_bytes::bytes(&hash, bytes.chunks(PIECE).nth(n).unwrap())).await.unwrap();
            }
            Frame::Kept { hash: h } => break assert_eq!(h, hash),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(asked, 4);
    one.until("held", |b| b.hash == hash && b.author == one.app.key() && b.holders.len() == 1).await;
    // put again, it's kept already. Unless it was lost, and no one else has a copy: then it's asked for again
    c.write_all(&put(&hash, bytes.len() as u64, &pieces)).await.unwrap();
    assert_eq!(next(&mut c, &mut frames, &mut waiting).await, Frame::Kept { hash: hash.clone() });
    one.app.runtime().stop(one.app.core().await.unwrap().0).await.unwrap();
    std::fs::remove_dir_all(one.home.path().join("bytes")).unwrap();
    one.until("back", |b| b.hash == hash).await;
    let mut c = TcpStream::connect(one.app.listen()).await.unwrap();
    let (mut frames, mut waiting) = (Frames::default(), Vec::new());
    c.write_all(&put(&hash, bytes.len() as u64, &pieces)).await.unwrap();
    for _ in 0..4 {
        let Frame::Ask { hash, .. } = next(&mut c, &mut frames, &mut waiting).await else { panic!("it doesn't ask") };
        let n = pieces.iter().position(|p| *p == hash).unwrap();
        c.write_all(&store_bytes::bytes(&hash, bytes.chunks(PIECE).nth(n).unwrap())).await.unwrap();
    }
    assert_eq!(next(&mut c, &mut frames, &mut waiting).await, Frame::Kept { hash: hash.clone() });
    // the frame itself is what a node sends, and what isn't put anywhere is nowhere
    assert_eq!(Frames::default().take(&kept(&hash)), [Frame::Kept { hash: hash.clone() }]);
    let none = sha256(b"nothing");
    c.write_all(&ask(&none, 1)).await.unwrap();
    assert_eq!(next(&mut c, &mut frames, &mut waiting).await, Frame::Bytes { hash: none, data: vec![] });

    // far isn't a member, and has none of it: it asks one for it
    far.meet(&[&one]).await;
    far.until("known there", |b| b.ntwk == ntwk).await;
    let mut c = TcpStream::connect(far.app.listen()).await.unwrap();
    let (mut frames, mut waiting) = (Frames::default(), Vec::new());
    for (n, p) in pieces.iter().enumerate() {
        c.write_all(&ask(p, 1)).await.unwrap();
        let Frame::Bytes { hash, data } = next(&mut c, &mut frames, &mut waiting).await else { panic!("not bytes") };
        assert!(hash == *p && data == bytes.chunks(PIECE).nth(n).unwrap(), "piece {n}");
    }
}

/// A core that ends is started again, follows what it did, and has what it had
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_core_started_again_goes_on() {
    let (mine, theirs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let one = node(mine.path()).await;
    let ntwk = one.app.start("ours", &[one.key.clone()], 2).await.unwrap();
    one.has_ntwk(1).await;
    let (hash, _) = one.app.put(&ntwk, b"some bytes").await.unwrap();

    // someone else's node: it has the ntwk only as it's told to follow it
    let home = tempfile::tempdir().unwrap();
    let opts = Options { keys: theirs.path().into(), peers_dir: None, follow: ntwk.clone(), ..Options::new(home.path(), ntwk_syncer::free_address().unwrap()) };
    let two = App::run(opts).await.unwrap();
    two.runtime().stop(two.core().await.unwrap().0).await.unwrap();
    let begun = Instant::now();
    while two.add_peer(one.app.listen()).await.is_err() || !two.ntwks().await.is_ok_and(|all| all.iter().any(|c| c.id == ntwk && c.here)) {
        assert!(begun.elapsed() < Duration::from_secs(60), "{:?}", two.status().await);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    one.until("held", |b| b.holders.len() == 1).await;
    one.app.runtime().stop(one.app.core().await.unwrap().0).await.unwrap();
    let begun = Instant::now();
    while one.app.core().await.is_err() || one.blob().await.is_none() {
        assert!(begun.elapsed() < Duration::from_secs(60));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(one.get(&hash).await.unwrap(), b"some bytes");
    assert_eq!(one.blob().await.unwrap().holders.len(), 1, "it says so once");
}

/// Things put one after another come to be looked at together, so the ntwk doesn't grow by one check for each, each time
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_things_are_seen_in_few_checks() {
    let keys = tempfile::tempdir().unwrap();
    let (one, two) = tokio::join!(node(keys.path()), node(keys.path()));
    one.meet(&[&two]).await;
    let ntwk = one.app.start("ours", &[one.key.clone(), two.key.clone()], 1).await.unwrap();
    one.has_ntwk(1).await;
    for n in 0..20u8 {
        one.app.put(&ntwk, &[n]).await.unwrap();
        tokio::time::sleep(LATELY / 40).await;
    }
    let seen = || async { one.app.blobs(&ntwk).await.unwrap().iter().filter(|b| b.copies > 0).count() };
    let begun = Instant::now();
    while seen().await < 20 {
        assert!(begun.elapsed() < Duration::from_secs(60), "{:#?}", one.app.blobs(&ntwk).await);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let events = || async { one.app.ntwks().await.unwrap()[0].events };
    tokio::time::sleep(LATELY).await;
    let before = events().await;
    tokio::time::sleep(LATELY * 2).await;
    let checks = events().await - before;
    println!("{checks} events in twice the time a check counts, with 20 things");
    // each of the 20 is seen at least three times in that, and more would be six rounds of each of two members at most
    assert!((3..=24).contains(&checks) && seen().await == 20, "{checks}");
}
