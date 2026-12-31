//! What counts, whoever wrote it: stores of events signed here, as a node that doesn't refuse what
//! store-ntwk does could write them, read by an app on its own.

mod accepts;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use accepts::{accepts, nearest, stored};
use ed25519_dalek::{Signer, SigningKey};
use ntwk_event::{encode, id_of, parse, to_sign};
use store_ntwk::{App, Blob, Options, Store};

/// A person, or a node
struct Who(SigningKey);

impl Who {
    fn new(seed: u8) -> Who {
        Who(SigningKey::from_bytes(&[seed; 32]))
    }

    /// Bare, as an app says it
    fn hex(&self) -> String {
        self.0.verifying_key().as_bytes().iter().map(|x| format!("{x:02x}")).collect()
    }

    /// As events name it
    fn key(&self) -> String {
        format!("ed25519:{}", self.hex())
    }
}

/// The events of a store, in the order written: each its id, its line of the log, and its file
#[derive(Default)]
struct Events(Vec<(String, String, Vec<u8>)>);

fn options(home: &Path, keys: &Path) -> Options {
    Options { keys: keys.into(), peers_dir: None, ..Options::new(home, ntwk_syncer::free_address().unwrap()) }
}

/// Wait until a store has this many events, and a moment more, for any that shouldn't come
async fn settled(home: &Path, n: usize) {
    for _ in 0..300 {
        if stored(home).len() >= n {
            tokio::time::sleep(Duration::from_millis(500)).await;
            return assert_eq!(stored(home).len(), n);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{} of {n} events", stored(home).len());
}

impl Events {
    /// Write an event of a ntwk, or, with none, a genesis: answers its id
    fn write(&mut self, who: &Who, ntwk: &str, parents: &[&str], body: &str) -> String {
        let parents: Vec<String> = parents.iter().map(|p| p.to_string()).collect();
        self.sign(who, encode(Some(ntwk).filter(|n| !n.is_empty()), &who.key(), &parents, body.as_bytes()).unwrap())
    }

    fn sign(&mut self, who: &Who, text: Vec<u8>) -> String {
        let id = id_of(&text);
        let e = parse(&text).unwrap();
        let (ntwk, parents) = (e.ntwk, e.parents);
        let file = [who.0.sign(to_sign(&id).as_bytes()).to_bytes().as_slice(), &text].concat();
        let after = if parents.is_empty() { "-".to_string() } else { parents.join(",") };
        self.0.push((id.clone(), format!("{id} {} {} {after}\n", ntwk.as_deref().unwrap_or("-"), who.key()), file));
        id
    }

    fn lay(&self, home: &Path, order: &[usize]) {
        let node = home.join("node");
        std::fs::create_dir_all(node.join("events")).unwrap();
        for (id, _, file) in &self.0 {
            std::fs::write(node.join("events").join(id), file).unwrap();
        }
        std::fs::write(node.join("log"), order.iter().map(|i| self.0[*i].1.as_str()).collect::<String>()).unwrap();
    }

    /// What an app makes of these, once it has read them all and written the `counted` accepts: the same
    /// whatever order they came in
    async fn read(&self, counted: usize) -> (Store, Vec<Blob>) {
        let n = self.0.len();
        let written: Vec<usize> = (0..n).collect();
        // every other one first, and those last to first: most come before what they follow
        let mixed = written.iter().rev().filter(|i| *i % 2 == 0).chain(written.iter().filter(|i| *i % 2 == 1)).copied().collect();
        let read = |order: Vec<usize>| async move {
            let home = tempfile::tempdir().unwrap();
            self.lay(home.path(), &order);
            let app = App::run(options(home.path(), &home.path().join("keys"))).await.unwrap();
            // and the vouch, and the output's genesis
            settled(home.path(), n + 2 + counted).await;
            let ntwks = app.ntwks().await.unwrap();
            assert_eq!(ntwks.len(), 1, "one store ntwk: {ntwks:?}");
            let blobs = app.blobs("").await.unwrap();
            assert_eq!(ntwks[0].events as usize, counted);

            let wrote = accepts(home.path(), &format!("sha256:{}", ntwks[0].id));
            let ids: BTreeSet<&String> = wrote.graph.keys().collect();
            for (event, follows) in &wrote.graph {
                assert_eq!(*follows, nearest(home.path(), event, &ids), "what {event} follows");
            }
            (ntwks.into_iter().next().unwrap(), blobs, wrote.graph)
        };
        let (a, b, c) = tokio::join!(read(written.clone()), read(written.into_iter().rev().collect()), read(mixed));
        assert!(a == b && a == c, "whatever order they came in: {a:#?} {b:#?} {c:#?}");
        (a.0, a.1)
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * 60 * MINUTE;

fn genesis(members: &[&Who]) -> String {
    format!("kind store\nname ours\nnonce 1\ncopies 2\n{}", members.iter().map(|m| format!("member {}\n", m.key())).collect::<String>())
}

fn member(kind: &str, who: &Who) -> String {
    format!("kind {kind}\nkey {}\n", who.key())
}

/// 64 hex, to be a hash of something
fn hash(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

fn put(n: u8) -> String {
    format!("kind put\ntime {n}\nhash sha256:{0}\nsize 5\npiece sha256:{0}\n", hash(n))
}

fn hold(n: u8) -> String {
    format!("kind hold\nbytes sha256:{}\n", hash(n))
}

fn check(at: u64, of: &Who, n: u8) -> String {
    format!("kind check\ntime {at}\nof {}\nbytes sha256:{}\n", of.key(), hash(n))
}

/// Who holds something, by whether it counts: these of those
fn held(b: &Blob, all: &[&Who]) -> Vec<(usize, bool)> {
    let mut got: Vec<_> = b.holders.iter().map(|h| (all.iter().position(|w| w.hex() == h.node).unwrap(), h.counts)).collect();
    got.sort();
    got
}

/// A member says it holds something, and that's no copy until another member has seen it
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_counts_once_another_member_has_seen_it() {
    let (me, a, b, outsider) = (Who::new(1), Who::new(2), Who::new(3), Who::new(4));
    let mut s = Events::default();
    let n = s.write(&me, "", &[], &genesis(&[&a, &b]));
    // anyone puts, and only a member holds
    let x = s.write(&outsider, &n, &[&n], &put(1));
    let x = s.write(&outsider, &n, &[&x], &hold(1));
    let x = s.write(&me, &n, &[&x], &hold(1));
    let x = s.write(&a, &n, &[&x], &hold(1));
    let x = s.write(&b, &n, &[&x], &hold(1));
    // b's was seen. A node's own word on itself isn't seeing, nor is anyone's who's no member
    let x = s.write(&a, &n, &[&x], &check(now(), &b, 1));
    let x = s.write(&a, &n, &[&x], &check(now(), &a, 1));
    let x = s.write(&outsider, &n, &[&x], &check(now(), &a, 1));
    s.write(&me, &n, &[&x], &check(now(), &a, 1));

    let (store, blobs) = s.read(5).await;
    assert_eq!((store.name.as_str(), store.author, store.copies), ("ours", me.hex(), 2));
    assert_eq!(store.members.into_iter().collect::<BTreeSet<_>>(), BTreeSet::from([a.hex(), b.hex()]));
    assert_eq!((blobs.len(), blobs[0].hash.clone(), blobs[0].size, blobs[0].author.clone()), (1, hash(1), 5, outsider.hex()));
    assert_eq!((held(&blobs[0], &[&a, &b]), blobs[0].copies), (vec![(0, false), (1, true)], 1));
}

/// Seen lately: by the check's word on when, and this node's clock
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_check_counts_for_a_while() {
    let (me, a, b) = (Who::new(1), Who::new(2), Who::new(3));
    let mut s = Events::default();
    let n = s.write(&me, "", &[], &genesis(&[&a, &b]));
    let mut x = n.clone();
    // nearly a day ago; more than one; both; on a clock that's a little ahead; and on one that's far off
    let cases = [vec![now() - DAY + 5 * MINUTE], vec![now() - DAY - MINUTE], vec![now(), now() - 2 * DAY], vec![now() + 5 * MINUTE], vec![now() + 2 * DAY], vec![0]];
    for (i, times) in cases.iter().enumerate() {
        let i = i as u8 + 1;
        x = s.write(&me, &n, &[&x], &put(i));
        x = s.write(&a, &n, &[&x], &hold(i));
        for at in times {
            x = s.write(&b, &n, &[&x], &check(*at, &a, i));
        }
    }
    let (_, blobs) = s.read(1 + 6 * 2 + 7).await;
    assert_eq!(blobs.iter().map(|b| b.copies).collect::<Vec<_>>(), [1, 0, 1, 1, 0, 0], "{blobs:#?}");
}

/// Who's a member is the creator's to say. What a node says is judged by whether it was one in what it had seen; and what
/// counts as a copy, by whether it is one now
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_is_who_the_creator_says() {
    let (me, a, b, c) = (Who::new(1), Who::new(2), Who::new(3), Who::new(4));
    let mut s = Events::default();
    let n = s.write(&me, "", &[], &genesis(&[&a, &b]));
    let x = s.write(&me, &n, &[&n], &put(1));
    // a member says who's another, and one that will be says it holds something too early
    let x = s.write(&a, &n, &[&x], &member("member", &c));
    let early = s.write(&c, &n, &[&x], &hold(1));
    let is = s.write(&me, &n, &[&early], &member("member", &c));
    // beside that, c hasn't seen it's one
    s.write(&c, &n, &[&early], &hold(1));
    let x = s.write(&me, &n, &[&is], &put(2));
    let x = s.write(&c, &n, &[&x], &hold(2));
    let x = s.write(&a, &n, &[&x], &hold(2));
    let x = s.write(&b, &n, &[&x], &check(now(), &c, 2));
    let x = s.write(&b, &n, &[&x], &check(now(), &a, 2));
    // removed and let again at once is removed: what it said stands, but is no copy
    let no = s.write(&me, &n, &[&x], &member("remove", &a));
    let yes = s.write(&me, &n, &[&x], &member("member", &a));
    let x = s.write(&a, &n, &[&no, &yes], &check(now(), &c, 1));
    s.write(&a, &n, &[&x], &hold(1));

    let (store, blobs) = s.read(10).await;
    assert_eq!(store.members.into_iter().collect::<BTreeSet<_>>(), BTreeSet::from([b.hex(), c.hex()]));
    assert!(blobs[0].holders.is_empty(), "{:?}", blobs[0]);
    assert_eq!((held(&blobs[1], &[&a, &b, &c]), blobs[1].copies), (vec![(0, false), (2, true)], 1));
}

/// What's no event of these, or says something no one could keep
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_makes_no_sense_does_not_count() {
    let (me, a) = (Who::new(1), Who::new(2));
    let mut s = Events::default();
    let n = s.write(&me, "", &[], &genesis(&[&a]));
    let mut x = n.clone();
    for bad in [
        genesis(&[&a]),
        "kind rename\nname x\n".to_string(),
        format!("kind member\nkey {}\n", a.hex()),
        put(1).replace("size 5", "size 0"),
        put(1).replace("size 5", "size 65537"),
        put(1).replace("size 5\n", ""),
        put(1).replace("piece", "part"),
        put(1).replace("\nhash sha256:", "\nhash "),
        format!("{}piece {}\n", put(1), hash(1)),
        "kind hold\n".to_string(),
        "kind check\n".to_string(),
    ] {
        x = s.write(&me, &n, &[&x], &bad);
    }
    // what follows all those is fine
    let x = s.write(&me, &n, &[&x], &put(1));
    s.write(&a, &n, &[&x], &hold(1));
    // and a genesis that keeps none, or is of something else, isn't shown as one of these
    s.write(&me, "", &[], &genesis(&[&a]).replace("copies 2", "copies 0"));
    s.write(&me, "", &[], "kind chat\nname lobby\nnonce 1\n");
    let (_, blobs) = s.read(3).await;
    assert_eq!((blobs.len(), blobs[0].holders.len()), (1, 1));
}

/// Pieces that don't make the hash are the mistake of who put them: they're never taken for what it says
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pieces_that_do_not_make_the_hash_are_refused() {
    let me = Who::new(1);
    let (right, wrong) = (b"right", b"wrong");
    let (h, w) = (store_bytes::sha256(right), store_bytes::sha256(wrong));
    let mut s = Events::default();
    let n = s.write(&me, "", &[], &genesis(&[]));
    let body = |hash: &str, piece: &str| format!("kind put\nhash sha256:{hash}\nsize 5\npiece sha256:{piece}\n");
    let x = s.write(&me, &n, &[&n], &body(&h, &w));
    s.write(&me, &n, &[&x], &body(&w, &w));
    let home = tempfile::tempdir().unwrap();
    s.lay(home.path(), &[0, 1, 2]);
    std::fs::create_dir_all(home.path().join("bytes")).unwrap();
    std::fs::write(home.path().join("bytes").join(&w), wrong).unwrap();
    let app = App::run(options(home.path(), &home.path().join("keys"))).await.unwrap();
    settled(home.path(), 3 + 2 + 3).await;
    let why = app.fetch("", &h).await.unwrap_err();
    assert!(why.contains("don't make its hash"), "{why}");
    let b = app.fetch("", &w).await.unwrap().blob.unwrap();
    assert_eq!(app.bytes(&b).await.unwrap(), wrong);
}
