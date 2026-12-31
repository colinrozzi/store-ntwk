//! Finding pieces among peers that don't have them, send something else, go, or never answer

use store_bytes::{ask, bytes, kept, node, put, sha256, Checks, Do, Frame, Frames, Seeking, Seen, PIECE};

fn peers(all: &[&str]) -> impl Fn(&str) -> Vec<String> {
    let all: Vec<String> = all.iter().map(|x| x.to_string()).collect();
    move |_| all.clone()
}

fn asks(todo: &[Do]) -> Vec<(&str, &str, u32)> {
    todo.iter().map(|d| if let Do::Ask { conn, hash, hops } = d { (conn.as_str(), hash.as_str(), *hops) } else { panic!("{d:?}") }).collect()
}

fn no(conn: &str, hash: &str) -> Do {
    Do::Answer { conn: conn.into(), hash: hash.into(), found: false }
}

#[test]
fn a_wrong_piece_is_dropped_and_asked_of_another_peer() {
    let h = sha256(b"right");
    let mut s = Seeking::default();
    s.want(&h, 1);
    assert_eq!(asks(&s.next(peers(&["a", "b"]))), [("a", h.as_str(), 1)]);
    assert_eq!(s.next(peers(&["a", "b"])), [], "asked once");
    assert_eq!(s.answered("a", &h, b"wrong".to_vec()), [Do::Wrong { conn: "a".into(), hash: h.clone() }]);
    assert_eq!(asks(&s.next(peers(&["a", "b"]))), [("b", h.as_str(), 1)]);
    assert_eq!(s.answered("b", &h, b"right".to_vec()), [Do::Keep { hash: h.clone(), data: b"right".to_vec() }]);
    assert_eq!(s.next(peers(&["a", "b"])), []);
    assert!(!s.nowhere(&h));
}

#[test]
fn a_piece_no_one_has_is_said_to_be_nowhere_once() {
    let h = sha256(b"x");
    let mut s = Seeking::default();
    for _ in 0..2 {
        s.want(&h, 1);
        assert_eq!(asks(&s.next(peers(&["a"]))).len(), 1, "wanted again, it's asked for again");
        assert_eq!(s.answered("a", &h, vec![]), []);
        assert_eq!(s.next(peers(&["a"])), []);
        assert!(s.nowhere(&h) && !s.nowhere(&h));
    }
}

#[test]
fn each_peer_is_asked_for_one_piece_at_a_time() {
    let mut hashes: Vec<String> = [b"1", b"2", b"3"].iter().map(|x| sha256(*x)).collect();
    hashes.sort();
    let mut s = Seeking::default();
    hashes.iter().for_each(|h| s.want(h, 0));
    assert_eq!(asks(&s.next(peers(&["a", "b"]))), [("a", hashes[0].as_str(), 0), ("b", hashes[1].as_str(), 0)]);
    // one that wasn't asked has no say
    assert_eq!(s.answered("b", &hashes[2], vec![]), []);
    s.answered("a", &hashes[0], vec![]);
    let next = s.next(peers(&["a", "b"]));
    assert_eq!(asks(&next), [("a", hashes[2].as_str(), 0)], "the first waits for b");
}

#[test]
fn one_that_goes_or_never_answers_is_passed_over() {
    let h = sha256(b"x");
    let mut s = Seeking::default();
    s.want(&h, 1);
    s.next(peers(&["a", "b", "c"]));
    s.closed("a");
    assert_eq!(asks(&s.next(peers(&["b", "c"]))), [("b", h.as_str(), 1)]);
    let mut ticks = 0;
    let next = loop {
        s.tick();
        ticks += 1;
        let next = s.next(peers(&["b", "c"]));
        if !next.is_empty() {
            break next;
        }
        assert!(ticks < 100);
    };
    assert_eq!(asks(&next), [("c", h.as_str(), 1)]);
    // late, but right
    assert_eq!(s.answered("b", &h, b"x".to_vec()).len(), 1);
    assert_eq!(s.answered("c", &h, vec![]), []);
    assert!(s.next(peers(&["b", "c"])).is_empty() && !s.nowhere(&h));
}

#[test]
fn a_piece_asked_for_through_a_node_is_not_asked_of_who_asked() {
    let h = sha256(b"x");
    let mut s = Seeking::default();
    s.want_for("a", &h, 0);
    s.want_for("b", &h, 0);
    assert_eq!(s.next(peers(&["a", "b"])), [no("a", &h), no("b", &h)]);
    assert!(!s.nowhere(&h), "this node didn't want it");
    s.want_for("a", &h, 0);
    assert_eq!(asks(&s.next(peers(&["a", "b"]))), [("b", h.as_str(), 0)]);
    let found = Do::Answer { conn: "a".into(), hash: h.clone(), found: true };
    assert_eq!(s.answered("b", &h, b"x".to_vec()), [Do::Keep { hash: h.clone(), data: b"x".to_vec() }, found]);
    // whoever asked has gone: it's no one's to seek
    s.want_for("a", &h, 0);
    s.closed("a");
    assert_eq!(s.next(peers(&["b"])), []);
}

#[test]
fn frames_come_apart_however_they_arrive() {
    let h = sha256(b"x");
    let piece = vec![b'\n'; PIECE];
    let sync = b"9\nsubscribe".to_vec();
    let all = [ask(&h, 1), sync.clone(), bytes(&h, &piece), bytes(&h, b""), b"5\nask x".to_vec()].concat();
    let want = || {
        let (hash, hash2, hash3) = (h.clone(), h.clone(), h.clone());
        vec![Frame::Ask { hash, hops: 1 }, Frame::Other(sync.clone()), Frame::Bytes { hash: hash2, data: piece.clone() }, Frame::Bytes { hash: hash3, data: vec![] }, Frame::Other(b"5\nask x".to_vec())]
    };
    for size in [1000, 65536, all.len()] {
        let mut f = Frames::default();
        assert_eq!(all.chunks(size).flat_map(|c| f.take(c)).collect::<Vec<_>>(), want());
    }
    let mut f = Frames::default();
    assert_eq!(f.take(&all[..70]).len() + all[70..].iter().take(200).flat_map(|b| f.take(&[*b])).count(), 2);
    // what's no frame goes on as it is, for ntwk-sync to refuse
    for bad in ["GET / HTTP/1.1\r\n", "99999999\nx", "x\n"] {
        assert_eq!(Frames::default().take(bad.as_bytes()), [Frame::Other(bad.into())]);
    }
}

/// Nodes in a ring, that each want a piece at the same moment. No clock ticks: nothing here is to need one.
/// Answers what each came to: whether it has the piece
fn ring(n: usize, with: Option<usize>, neighbours: impl Fn(usize) -> Vec<usize>) -> Vec<bool> {
    let h = sha256(b"x");
    let mut nodes: Vec<(Seeking, bool)> = (0..n).map(|i| (Seeking::default(), with == Some(i))).collect();
    let peers: Vec<Vec<String>> = (0..n).map(|i| neighbours(i).iter().map(|p| p.to_string()).collect()).collect();
    // from, to, and an ask with its hops or an answer with its data
    let mut wire: std::collections::VecDeque<(usize, usize, Result<u32, Vec<u8>>)> = Default::default();
    let mut out = |i: usize, todo: Vec<Do>, has: &mut bool, wire: &mut std::collections::VecDeque<_>| {
        for d in todo {
            match d {
                Do::Ask { conn, hops, .. } => wire.push_back((i, conn.parse().unwrap(), Ok(hops))),
                Do::Keep { .. } => *has = true,
                Do::Answer { conn, found, .. } => wire.push_back((i, conn.parse().unwrap(), Err(if found { b"x".to_vec() } else { vec![] }))),
                Do::Wrong { .. } => panic!("{d:?}"),
            }
        }
    };
    for (i, (s, has)) in nodes.iter_mut().enumerate().filter(|(_, (_, has))| !has) {
        s.want(&h, 1);
        let todo = s.next(|_| peers[i].clone());
        out(i, todo, has, &mut wire);
    }
    while let Some((from, i, said)) = wire.pop_front() {
        let (s, has) = &mut nodes[i];
        let todo = match said {
            Ok(_) if *has => vec![Do::Answer { conn: from.to_string(), hash: h.clone(), found: true }],
            Ok(0) => vec![no(&from.to_string(), &h)],
            Ok(hops) => {
                s.want_for(&from.to_string(), &h, hops - 1);
                vec![]
            }
            Err(data) => s.answered(&from.to_string(), &h, data),
        };
        out(i, todo, has, &mut wire);
        let todo = s.next(|_| peers[i].clone());
        out(i, todo, has, &mut wire);
    }
    nodes.iter_mut().map(|(s, has)| if *has { true } else { assert!(s.nowhere(&h), "one still waits"); false }).collect()
}

#[test]
fn nodes_that_want_the_same_at_once_do_not_wait_for_each_other() {
    for n in 2..6 {
        let around = |i: usize| vec![(i + 1) % n, (i + n - 1) % n];
        assert_eq!(ring(n, None, around), vec![false; n]);
        assert_eq!(ring(n, None, |i| (0..n).filter(|p| *p != i).collect()), vec![false; n]);
    }
    // two that know each other, and one that has it
    assert_eq!(ring(3, Some(2), |i| (0..3).filter(|p| *p != i).collect()), [true; 3]);
}

#[test]
fn what_is_put_says_as_many_pieces_as_its_size_comes_to() {
    let (h, p) = (sha256(b"all"), vec![sha256(b"1"), sha256(b"2")]);
    let read = |f: Vec<u8>| Frames::default().take(&f).remove(0);
    let size = PIECE as u64 + 1;
    assert_eq!(read(put(&h, size, &p)), Frame::Put { hash: h.clone(), size, pieces: p.clone() });
    assert_eq!(read(kept(&h)), Frame::Kept { hash: h.clone() });
    assert_eq!(read(node(&h)), Frame::Node { key: h.clone() });
    for bad in [put(&h, size - 1, &p), put(&h, 2 * size, &p), put(&h, 0, &[]), put("x", size, &p), put(&h, 1, &["x".into()]), node("x"), kept("x")] {
        assert_eq!(read(bad.clone()), Frame::Other(bad));
    }
}

fn what(of: &[&[u8]]) -> Vec<(String, String)> {
    of.iter().map(|x| (format!("all of {}", String::from_utf8_lossy(x)), sha256(x))).collect()
}

#[test]
fn a_copy_is_seen_only_by_its_right_bytes() {
    let mut c = Checks::default();
    c.begin("a", "n", "box", what(&[b"1", b"2", b"3"]));
    assert!(c.is_on("box") && !c.is_on("mac"));
    let mut say = |piece: &[u8], data: &[u8]| {
        assert_eq!(c.next(), [("a".to_string(), sha256(piece))]);
        assert_eq!((c.next(), c.over()), (vec![], vec![]), "one at a time");
        c.answered("b", &sha256(piece), piece);
        c.answered("a", &sha256(b"another"), b"another");
        assert_eq!(c.next(), [], "that's no answer to it");
        c.answered("a", &sha256(piece), data);
    };
    say(b"1", b"1");
    say(b"2", b"");
    say(b"3", b"not 3");
    let right = vec!["all of 1".to_string()];
    let wrong = vec!["all of 2".to_string(), "all of 3".to_string()];
    assert_eq!(c.over(), [Seen { ntwk: "n".into(), node: "box".into(), right, wrong }]);
    assert_eq!((c.next(), c.over(), c.is_on("box")), (vec![], vec![], false));
}

/// Nothing is said of a copy that couldn't be asked about: its node may only be away
#[test]
fn a_node_that_goes_or_never_answers_has_shown_what_it_had_shown() {
    for goes in [true, false] {
        let mut c = Checks::default();
        c.begin("a", "n", "box", what(&[b"1", b"2", b"3"]));
        c.next();
        c.answered("a", &sha256(b"1"), b"1");
        c.next();
        if goes {
            c.closed("a");
        } else {
            c.tick();
            assert_eq!(c.over(), [], "it has a while");
            (0..100).for_each(|_| c.tick());
        }
        assert_eq!(c.next(), []);
        assert_eq!(c.over(), [Seen { ntwk: "n".into(), node: "box".into(), right: vec!["all of 1".into()], wrong: vec![] }]);
    }
}

#[test]
fn a_setting_says_what_its_in() {
    use store_bytes::{room, time};
    assert_eq!((room("50G"), room("1T"), room("0M")), (Some(50 << 30), Some(1 << 40), Some(0)));
    assert_eq!((time("90s"), time("12h"), time("7d")), (Some(90_000), Some(43_200_000), Some(604_800_000)));
    for bad in ["", "50", "G", "50 G", "50g", "-1G", "1.5G", "99999999T"] {
        assert_eq!(room(bad), None, "{bad}");
    }
    assert_eq!((time("0s"), time("5"), time("5w")), (None, None, None));
}
