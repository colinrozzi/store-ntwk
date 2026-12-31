//! What a store ntwk goes by in the commands: its name or the start of its id. It depends on what this node
//! holds: one that more than one has is refused, with the ids it could mean.

use crate::Store;

/// The least of an id that names something, in hex characters
pub const SHORTEST: usize = 6;

/// The store ntwk this names. With no name, the one there is: a machine mostly follows one
pub fn find_ntwk<'a>(ntwks: &'a [Store], name: Option<&str>) -> Result<&'a Store, String> {
    let is = |p: &Store, name: &str| {
        let start = name.to_ascii_lowercase();
        p.name == name || (start.len() >= SHORTEST && p.id.starts_with(&start))
    };
    let found: Vec<&Store> = ntwks.iter().filter(|p| p.here && name.is_none_or(|n| is(p, n))).collect();
    match (found.as_slice(), name) {
        ([p], _) => Ok(p),
        ([], Some(name)) => Err(format!("no store ntwk {name}")),
        ([], None) => Err("no store ntwk is here: start one with `store-ntwk new <name>`, or `follow` someone's".to_string()),
        (_, name) => Err(format!(
            "more than one store ntwk{}: say which with --in and its id: {}",
            name.map(|n| format!(" is {n}")).unwrap_or_default(),
            found.iter().map(|p| format!("{} ({})", p.id, p.name.escape_debug())).collect::<Vec<_>>().join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_ntwk_goes_by_its_name_or_the_start_of_its_id_and_needs_neither_if_its_the_only_one() {
        let p = |id: &str, name: &str, here: bool| Store { id: id.repeat(16), name: name.into(), author: String::new(), copies: 2, members: vec![], events: 1, here };
        let one = [p("abcd", "mine", true), p("ffff", "", false)];
        assert_eq!(find_ntwk(&one, None).unwrap().name, "mine");
        let two = [p("abcd", "mine", true), p("0123", "theirs", true), p("4567", "theirs", true)];
        assert!(find_ntwk(&two, None).unwrap_err().contains("--in"));
        assert_eq!(find_ntwk(&two, Some("mine")).unwrap().id, "abcd".repeat(16));
        assert_eq!(find_ntwk(&two, Some("012301")).unwrap().id, "0123".repeat(16));
        assert!(find_ntwk(&two, Some("theirs")).unwrap_err().contains(&"4567".repeat(16)));
        assert!(find_ntwk(&two, Some("0123")).is_err() && find_ntwk(&[], None).is_err());
    }
}
